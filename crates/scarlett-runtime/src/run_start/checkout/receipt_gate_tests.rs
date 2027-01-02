use super::*;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use serde_json::{Value, json};
use sqlx::postgres::PgConnectOptions;
use std::error::Error;

const BRANCH: &str = "scarlett/receipt-fixture";
const TOOLCHAIN: &str = "fixture-toolchain";

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

struct Fixture {
    checkout: Checkout,
    remote: PathBuf,
    root: TempDir,
    key: Ed25519KeyPair,
    pool: PgPool,
    base: String,
}

impl Fixture {
    async fn new() -> TestResult<Self> {
        let options: PgConnectOptions = std::env::var("SCARLETT_PG_TEST_URL")?.parse()?;
        assert_eq!(
            std::env::var("SCARLETT_TEST_DISPOSABLE_DB")?.as_str(),
            "yes"
        );
        assert!(matches!(
            options.get_host(),
            "127.0.0.1" | "localhost" | "::1"
        ));
        assert!(!matches!(options.get_port(), 5432 | 54341));
        let schema = format!("receipt_gate_{}", uuid::Uuid::new_v4().simple());
        let search_path = format!("{schema},public");
        let pool = PgPool::connect_with(options.options([("search_path", search_path.as_str())])).await?;
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(&format!("CREATE SCHEMA {schema}")).execute(&mut *tx).await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('scarlett_verification_rejections_schema', 0))")
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(include_str!(
            "../../../../../migrations/verification-rejections.sql"
        ))
        .execute(&mut *tx)
        .await?;
        sqlx::query("SELECT pg_advisory_xact_lock(7383917204611)")
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(include_str!("../../../../../migrations/0533-worker-identities.sql"))
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(concat!(
            include_str!("../../../tests/pg/support/receipt_scope.sql"),
            include_str!("../../../../../migrations/0534-clause-contracts.sql"),
            include_str!("../../../../../migrations/0539-contract-submissions.sql"),
        ))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        let root = tempfile::tempdir()?;
        let seed = root.path().join("seed");
        let remote = root.path().join("remote.git");
        let workspaces = root.path().join("workspaces");
        let receipts = root.path().join("receipts");
        fs::create_dir(&seed)?;
        fs::create_dir(&workspaces)?;
        fs::create_dir(&receipts)?;
        let git = Git::new(root.path(), &seed)?;
        git.local(&["init", "-q", "--initial-branch=main"])?;
        git.local(&["config", "user.name", "Fixture"])?;
        git.local(&["config", "user.email", "fixture@example.invalid"])?;
        fs::create_dir(seed.join("tests"))?;
        fs::write(seed.join("tests/example.rs"), b"original test\n")?;
        fs::write(seed.join("value.txt"), b"original\n")?;
        git.local(&["add", "--all"])?;
        git.local(&["commit", "-qm", "initial"])?;
        let base = git.local(&["rev-parse", "HEAD"])?;
        git.local(&["branch", BRANCH])?;
        git.local(&[
            "clone",
            "--bare",
            "--no-local",
            ".",
            remote.to_str().ok_or("remote path")?,
        ])?;
        let mapping = Mapping {
            org_id: "org".into(),
            factory_project_id: uuid::Uuid::new_v4().to_string(),
            project_repository_id: Some("repo".into()),
            mirror_path: Some(remote.clone()),
            remote_url: None,
            token_env: None,
            publish_branch: None,
            revision: base.clone(),
            toolchain: None,
            unattended: false,
            base_branch: None,
        };
        let lease = PublicationLease {
            task_id: uuid::Uuid::new_v4().to_string(),
            generation: 2,
            worker_id: "candidate-worker:1:2:00000000-0000-4000-8000-000000000001".into(),
            worker_principal: "candidate-worker".into(),
            pool: pool.clone(),
        };
        let store = ArtifactStore::open(&root.path().join("artifacts"))?;
        let mut checkout = provision_workspace(mapping, workspaces, Some(store), Some(lease))?;
        checkout.mapping.remote_url = Some(format!("file://{}", remote.display()));
        checkout.mapping.publish_branch = Some(BRANCH.into());
        checkout.receipt_root = Some(receipts);
        let key = key(7)?;
        fs::write(root.path().join("trusted.pub"), key.public_key().as_ref())?;
        crate::pg::worker_keys::register_worker_key(
            &pool, &checkout.mapping.factory_project_id, "verifier-worker",
            key.public_key().as_ref(), 1,
        ).await?;
        Ok(Self {
            checkout,
            remote,
            root,
            key,
            pool,
            base,
        })
    }

    fn receipt_for(&mut self, change: Change) -> TestResult<Value> {
        let cwd = &self.checkout.roots.worktree;
        let git = Git::new(self.root.path(), cwd)?;
        match change {
            Change::Ordinary => fs::write(cwd.join("value.txt"), b"updated\n")?,
            Change::Add => fs::write(cwd.join("tests/new.rs"), b"new test\n")?,
            Change::Rename => fs::rename(cwd.join("tests/example.rs"), cwd.join("outside.rs"))?,
            Change::Delete => fs::remove_file(cwd.join("tests/example.rs"))?,
            Change::Core(path) => {
                let target = cwd.join(path);
                fs::create_dir_all(target.parent().ok_or("core parent")?)?;
                fs::write(target, b"proposed change\n")?;
            }
        }
        git.local(&["add", "--all"])?;
        let tree = git.local(&["write-tree"])?;
        let patch = git.local(&["diff", "--cached", "--binary", "--no-renames", "HEAD"])?;
        let artifact = self
            .checkout
            .artifact_store
            .as_ref()
            .ok_or("store")?
            .put_scoped(&self.checkout.artifact_access, patch.as_bytes())?;
        self.checkout.applied_tree = Some(tree.clone());
        self.checkout.applied_artifact = Some(artifact.clone());
        let lease = self.checkout.publication_lease().ok_or("lease")?;
        Ok(json!({
            "task_id": lease.task_id, "worker_id": lease.worker_id, "author_id": lease.worker_id,
            "reviewer_id": format!("ed25519:{}", blake3::hash(self.key.public_key().as_ref()).to_hex()), "generation": lease.generation,
            "tree": tree, "base": self.base, "branch": BRANCH, "approved": true, "formatted": true,
            "repository": self.checkout.remote_url(), "package": "fixture", "policy": "scarlett-cargo-v1",
            "toolchain": TOOLCHAIN, "artifact_id": artifact, "passed": 1, "failed": 0, "ignored": 0,
            "expires": chrono::Utc::now().timestamp() + 600,
        }))
    }

    async fn authorize(
        &self,
        receipt: &Value,
        signer: &Ed25519KeyPair,
    ) -> TestResult<Result<(), String>> {
        let root = self
            .checkout
            .receipt_root
            .as_ref()
            .ok_or("receipt directory")?;
        let tree = self.checkout.applied_tree().ok_or("candidate tree")?;
        let bytes = serde_json::to_vec(receipt)?;
        let signature = signer.sign(&bytes);
        UnparsedPublicKey::new(&ED25519, signer.public_key().as_ref())
            .verify(&bytes, signature.as_ref())
            .map_err(|_| "invalid fixture signature")?;
        fs::write(root.join(format!("{tree}.json")), bytes)?;
        fs::write(root.join(format!("{tree}.sig")), signature.as_ref())?;
        Ok(self
            .checkout
            .require_receipt_with(
                tree,
                BRANCH,
                "fixture",
                1,
                || Some(self.root.path().join("trusted.pub")),
                || Some(TOOLCHAIN.into()),
            )
            .await.map(|_| ()))
    }

    async fn refused(&self, receipt: &Value, key: &Ed25519KeyPair, expected: &str) -> TestResult {
        let error = self
            .authorize(receipt, key)
            .await?
            .expect_err("release gate must reject");
        self.recorded(&error, expected).await
    }

    async fn recorded(&self, error: &str, expected: &str) -> TestResult {
        assert_eq!(
            error.split_once(": ").map(|(code, _)| code),
            Some(expected),
            "{error}"
        );
        assert!(!error.contains("could not persist"), "{error}");
        let lease = self.checkout.publication_lease().ok_or("lease")?;
        let records: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM factory_verification_rejections
             WHERE task_id = $1::uuid AND generation = 2 AND worker_id = $2 AND tree = $3 AND code = $4",
        )
        .bind(&lease.task_id)
        .bind(&lease.worker_id)
        .bind(self.checkout.applied_tree().ok_or("tree")?)
        .bind(expected)
        .fetch_one(&self.pool).await?;
        assert_eq!(records, 1);
        let git = Git::new(self.root.path(), &self.remote)?;
        assert_eq!(
            git.local(&["rev-parse", &format!("refs/heads/{BRANCH}")])?,
            self.base
        );
        Ok(())
    }
}

fn key(seed: u8) -> TestResult<Ed25519KeyPair> {
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).map_err(|_| "invalid fixture key".into())
}

enum Change {
    Ordinary,
    Add,
    Rename,
    Delete,
    Core(&'static str),
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn candidate_cannot_be_its_own_verifier_across_claims() -> TestResult {
    let mut fixture = Fixture::new().await?;
    let valid = fixture.receipt_for(Change::Ordinary)?;
    fixture.authorize(&valid, &fixture.key).await??;
    let lease = fixture.checkout.publication_lease.as_mut().ok_or("lease")?;
    lease.worker_principal = "verifier-worker".into();
    fixture.refused(&valid, &fixture.key, "authority").await?;
    let lease = fixture.checkout.publication_lease.as_mut().ok_or("lease")?;
    lease.worker_id = "candidate-worker:2:3:00000000-0000-4000-8000-000000000002".into();
    lease.generation = 3;
    let mut retried = valid;
    retried["worker_id"] = json!(lease.worker_id);
    retried["author_id"] = json!(lease.worker_id);
    retried["generation"] = json!(lease.generation);
    let denied = fixture.authorize(&retried, &fixture.key).await?.expect_err("self-verification");
    assert!(denied.starts_with("authority: "), "{denied}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn release_refuses_wrong_receipts_before_git_and_records_reason() -> TestResult {
    let mut fixture = Fixture::new().await?;
    let valid = fixture.receipt_for(Change::Ordinary)?;
    fixture.authorize(&valid, &fixture.key).await??;
    fixture
        .refused(&valid, &key(8)?, "invalid_signature")
        .await?;
    for (field, value, expected) in [
        ("tree", json!("f".repeat(40)), "tree"),
        ("policy", json!("wrong"), "policy"),
        ("generation", json!(1), "stale"),
        ("expires", json!(1), "expiry"),
        ("formatted", json!(false), "formatting_failed"),
    ] {
        let mut receipt = valid.clone();
        receipt[field] = value;
        fixture.refused(&receipt, &fixture.key, expected).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn release_without_receipt_files_records_reason() -> TestResult {
    for (missing, expected) in [("json", "invalid_receipt"), ("sig", "invalid_signature")] {
        let mut fixture = Fixture::new().await?;
        let valid = fixture.receipt_for(Change::Ordinary)?;
        fixture.authorize(&valid, &fixture.key).await??;
        let receipts = fixture
            .checkout
            .receipt_root
            .as_ref()
            .ok_or("receipt directory")?;
        let tree = fixture.checkout.applied_tree().ok_or("candidate tree")?;
        fs::remove_file(receipts.join(format!("{tree}.{missing}")))?;
        let error = fixture
            .checkout
            .require_receipt_with(
                tree,
                BRANCH,
                "fixture",
                1,
                || Some(fixture.root.path().join("trusted.pub")),
                || Some(TOOLCHAIN.into()),
            )
            .await
            .expect_err("release gate must reject");
        assert!(error.contains("Missing independent"), "{error}");
        fixture.recorded(&error, expected).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn protected_policy_edit_requires_independent_review_before_seal() -> TestResult {
    for change in [
        Change::Add,
        Change::Rename,
        Change::Delete,
        Change::Core("goals/product.yaml"),
        Change::Core("budgets/daily.yaml"),
        Change::Core("ledger/period.json"),
        Change::Core("gates/config.yaml"),
        Change::Core("holdouts/private.rs"),
        Change::Core("event-log/events.json"),
        Change::Core("merge-rules/policy.yaml"),
        Change::Core("authority/owners.yaml"),
    ] {
        let mut fixture = Fixture::new().await?;
        let protected = fixture.receipt_for(change)?;
        fixture
            .refused(&protected, &fixture.key, "separate_policy_review")
            .await?;
    }
    let mut fixture = Fixture::new().await?;
    let valid = fixture.receipt_for(Change::Ordinary)?;
    fixture.checkout.mapping.revision = "e".repeat(40);
    fixture
        .refused(&valid, &fixture.key, "policy_comparison_failed")
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn delivery_integrity_rejects_changed_artifact_after_prior_verification() -> TestResult {
    let mut fixture = Fixture::new().await?;
    let valid = fixture.receipt_for(Change::Ordinary)?;
    fixture.authorize(&valid, &fixture.key).await??;
    let tree = fixture.checkout.applied_tree().ok_or("candidate tree")?;
    let git = Git::new(fixture.root.path(), &fixture.checkout.roots.worktree)?;
    let mut active = || async { true };
    let key_path = fixture.root.path().join("trusted.pub");
    let verified = fixture
        .checkout
        .require_delivery_integrity(
            &git,
            &tree,
            BRANCH,
            "fixture",
            1,
            &mut active,
            || Some(key_path.clone()),
            || Some(TOOLCHAIN.into()),
        )
        .await;
    assert!(verified.is_ok(), "{verified:?}");
    fs::write(
        fixture.checkout.roots.worktree.join("value.txt"),
        b"changed after verification\n",
    )?;
    git.local(&["add", "--all"])?;
    let changed = fixture
        .checkout
        .require_delivery_integrity(
            &git,
            &tree,
            BRANCH,
            "fixture",
            1,
            &mut active,
            || Some(key_path.clone()),
            || Some(TOOLCHAIN.into()),
        )
        .await;
    assert!(
        matches!(&changed, Err(publication::PublishError::InvalidRequest(message)) if message.contains("staged tree changed before delivery")),
        "{changed:?}"
    );
    git.local(&["read-tree", &tree])?;
    let receipts = fixture
        .checkout
        .receipt_root
        .as_ref()
        .ok_or("receipt directory")?;
    fs::remove_file(receipts.join(format!("{tree}.sig")))?;
    let receipt_removed = fixture
        .checkout
        .require_delivery_integrity(
            &git,
            &tree,
            BRANCH,
            "fixture",
            1,
            &mut active,
            || Some(key_path),
            || Some(TOOLCHAIN.into()),
        )
        .await;
    assert!(
        matches!(&receipt_removed, Err(publication::PublishError::InvalidRequest(message)) if message.contains("delivery receipt rejected")),
        "{receipt_removed:?}"
    );
    let remote_git = Git::new(fixture.root.path(), &fixture.remote)?;
    assert_eq!(
        remote_git.local(&["rev-parse", &format!("refs/heads/{BRANCH}")])?,
        fixture.base
    );
    Ok(())
}
