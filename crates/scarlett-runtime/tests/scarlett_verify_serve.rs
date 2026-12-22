//! End-to-end checks of the request exchange between the server side
//! (`Checkout`) and the real `scarlett-verify serve` process.
use std::{
    error::Error,
    fs,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    str::FromStr,
    time::{Duration, Instant},
};

use ring::signature::KeyPair;
use scarlett_runtime::{
    artifacts::{
        ArtifactStore,
        access::{ArtifactAccessScope, encode_signed_binding, signed_scope_payload},
        rejection::RejectionCode,
    },
    run_start::{
        checkout::{
            PublicationLease,
            exchange::{
                VerificationAnswer, VerificationRequest, VerifierPolicy, read_answer,
                request_pending, write_request,
            },
            provision,
        },
        session::RunBinding,
    },
    sandbox::AllowedRoots,
};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const CHILD: &str = "SCARLETT_VERIFY_SERVE_CHILD";
const REPOSITORY: &str = "https://example.invalid/fixture.git";
const BRANCH: &str = "scarlett/fixture";
const SOURCE: &str = "pub fn add(a: i32, b: i32) -> i32 {\n    a - b\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn guard() {\n        assert_eq!(super::add(2, 0), 2);\n    }\n}\n";
/// Includes one test that is wrong until the candidate fixes `add`.
const PROTECTED_TEST: &str = "#[test]\nfn adds_pair() {\n    assert_eq!(fixture::add(2, 3), 5);\n}\n";

fn git(directory: &Path, args: &[&str]) -> TestResult<String> {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(directory)
        .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

struct Serve(Child);

impl Serve {
    fn terminate(mut self) -> TestResult<std::process::ExitStatus> {
        let pid = rustix::process::Pid::from_child(&self.0);
        rustix::process::kill_process(pid, rustix::process::Signal::TERM)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = self.0.try_wait()? {
                return Ok(status);
            }
            if Instant::now() > deadline {
                return Err("verifier ignored SIGTERM".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Lab {
    _root: Option<tempfile::TempDir>,
    dir: PathBuf,
}

impl Lab {
    fn new() -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let dir = root.path().canonicalize()?;
        for name in ["requests", "receipts", "artifacts", "scratch", "keys", "sandbox"] {
            fs::create_dir(dir.join(name))?;
            fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o700))?;
        }
        let seed = dir.join("seed");
        fs::create_dir_all(seed.join("src"))?;
        fs::create_dir_all(seed.join("tests"))?;
        fs::create_dir_all(seed.join(".cargo"))?;
        // Debian resolves /usr/bin/cc through /etc/alternatives, which the
        // sandbox does not mount. Naming the real compiler avoids that link.
        fs::write(
            seed.join(".cargo/config.toml"),
            format!(
                "[target.'cfg(all())']\nlinker = {:?}\n",
                fs::canonicalize("/usr/bin/cc")?
            ),
        )?;
        fs::write(
            seed.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )?;
        fs::write(
            seed.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
        )?;
        fs::write(seed.join("src/lib.rs"), SOURCE)?;
        fs::write(seed.join("tests/pair.rs"), PROTECTED_TEST)?;
        git(&seed, &["init", "-q", "-b", "main"])?;
        git(&seed, &["add", "."])?;
        git(&seed, &["commit", "-qm", "trusted base"])?;
        // A commit that exists in the mirror but was never accepted on main.
        git(&seed, &["checkout", "-q", "-b", "scarlett/unreviewed"])?;
        fs::write(seed.join("tests/pair.rs"), "#[test]\nfn adds_pair() {}\n")?;
        git(&seed, &["commit", "-qam", "unreviewed"])?;
        git(&seed, &["checkout", "-q", "main"])?;
        git(&dir, &["clone", "-q", "--bare", "seed", "mirror.git"])?;
        let lab = Self {
            _root: Some(root),
            dir,
        };
        fs::write(
            lab.file("policy.json"),
            json!({"repositories": [{
                "org_id": "local", "factory_project_id": "project",
                "repository": REPOSITORY, "mirror_path": lab.file("mirror.git"),
                "trusted_ref": "refs/heads/main",
                "packages": [{"name": "fixture", "required_tests": ["adds_pair", "tests::guard"]}]
            }]})
            .to_string(),
        )?;
        fs::set_permissions(lab.file("policy.json"), fs::Permissions::from_mode(0o600))?;
        fs::write(
            lab.file("repositories.json"),
            json!([{
                "org_id": "local", "factory_project_id": "project",
                "mirror_path": lab.file("mirror.git"), "remote_url": REPOSITORY,
                "publish_branch": BRANCH, "revision": lab.revision("refs/heads/main")?
            }])
            .to_string(),
        )?;
        let keygen = Command::new(env!("CARGO_BIN_EXE_scarlett-verify"))
            .arg("keygen")
            .arg("--private-key")
            .arg(lab.file("keys/verifier.pk8"))
            .arg("--public-key")
            .arg(lab.file("keys/verifier.pub"))
            .status()?;
        assert!(keygen.success());
        Ok(lab)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn revision(&self, name: &str) -> TestResult<String> {
        Ok(git(&self.file("mirror.git"), &["rev-parse", name])?.trim().to_owned())
    }

    fn rustc() -> PathBuf {
        Path::new(env!("CARGO")).with_file_name("rustc")
    }

    fn toolchain() -> TestResult<String> {
        let output = Command::new(Self::rustc()).arg("-Vv").output()?;
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    }

    fn serve(&self) -> TestResult<Serve> {
        Ok(Serve(self.serve_command().spawn()?))
    }

    fn serve_command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_scarlett-verify"));
        command
            .arg("serve")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", std::env::var_os("HOME").unwrap_or_default())
            .env("SCARLETT_VERIFICATION_REQUESTS", self.file("requests"))
            .env("SCARLETT_VERIFIED_RECEIPTS", self.file("receipts"))
            .env("SCARLETT_ARTIFACT_STORE", self.file("artifacts"))
            .env("SCARLETT_VERIFIER_POLICY", self.file("policy.json"))
            .env("SCARLETT_VERIFIER_SCRATCH", self.file("scratch"))
            .env("SCARLETT_VERIFIER_SIGNING_KEY", self.file("keys/verifier.pk8"))
            .env("SCARLETT_CARGO", env!("CARGO"))
            .env("SCARLETT_RUSTC", Self::rustc())
            .stdin(Stdio::null());
        command
    }

    /// Runs `name` again in a process that has the server's environment.
    fn as_server(&self, name: &str, wait: &str) -> TestResult {
        let status = Command::new(std::env::current_exe()?)
            .args([name, "--exact", "--nocapture"])
            .env(CHILD, &self.dir)
            .env("SCARLETT_LOCAL_REPOSITORY_MAP", self.file("repositories.json"))
            .env("SCARLETT_VERIFICATION_REQUESTS", self.file("requests"))
            .env("SCARLETT_VERIFICATION_WAIT_SECONDS", wait)
            .env("SCARLETT_VERIFIED_RECEIPTS", self.file("receipts"))
            .env("SCARLETT_ARTIFACT_STORE", self.file("artifacts"))
            .env("SCARLETT_VERIFIER_PUBLIC_KEY", self.file("keys/verifier.pub"))
            .env("SCARLETT_VERIFIED_TOOLCHAIN", Self::toolchain()?)
            .env_remove("SCARLETT_VERIFIER_SIGNING_KEY")
            .status()?;
        assert!(status.success(), "{name} failed as the server");
        Ok(())
    }

    /// Stores a patch that rewrites src/lib.rs and returns a truthful request.
    fn candidate(&self, source: &str) -> TestResult<VerificationRequest> {
        let work = tempfile::tempdir_in(&self.dir)?;
        let checkout = work.path().join("checkout");
        git(&self.dir, &["clone", "-q", "mirror.git", checkout.to_str().ok_or("path")?])?;
        fs::write(checkout.join("src/lib.rs"), source)?;
        git(&checkout, &["add", "src/lib.rs"])?;
        let patch = git(&checkout, &["diff", "--cached"])?;
        let policy = VerifierPolicy::load(&self.file("policy.json"))?;
        let access = policy.repository(REPOSITORY).ok_or("policy")?.artifact_access()?;
        let store = ArtifactStore::open(&self.file("artifacts"))?;
        Ok(VerificationRequest {
            request_id: Uuid::new_v4().simple().to_string(),
            tree: git(&checkout, &["write-tree"])?.trim().to_owned(),
            base: self.revision("refs/heads/main")?,
            package: "fixture".into(),
            passed: 2,
            artifact_id: store.put_scoped(&access, patch.as_bytes())?,
            task_id: Uuid::new_v4().to_string(),
            generation: 1,
            worker_id: "worker:1".into(),
            repository: REPOSITORY.into(),
            branch: BRANCH.into(),
            expires: chrono::Utc::now().timestamp() + 500,
        })
    }

    fn submit(&self, request: &VerificationRequest) -> TestResult {
        Ok(write_request(&self.file("requests"), request)?)
    }

    fn answer(&self, request: &VerificationRequest) -> TestResult<VerificationAnswer> {
        let deadline = Instant::now() + Duration::from_secs(400);
        loop {
            if let Some(answer) = read_answer(&self.file("requests"), &request.request_id)? {
                return Ok(answer);
            }
            if Instant::now() > deadline {
                return Err("verifier did not answer".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn receipts(&self) -> TestResult<usize> {
        Ok(fs::read_dir(self.file("receipts"))?.count())
    }
}

fn fixed() -> String {
    SOURCE.replace("a - b", "a + b")
}

fn child_lab() -> Option<Lab> {
    std::env::var_os(CHILD).map(|dir| Lab {
        _root: None,
        dir: dir.into(),
    })
}

/// Provisions the real checkout for a leased run and applies the good patch.
async fn leased_checkout(
    lab: &Lab,
) -> TestResult<(scarlett_runtime::run_start::checkout::Checkout, String, sqlx::PgPool, String)> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")
        .map_err(|_| "SCARLETT_PG_TEST_URL must name a disposable loopback database")?;
    let options = PgConnectOptions::from_str(&url)?;
    assert!(matches!(options.get_host(), "127.0.0.1" | "localhost" | "::1"));
    let schema = format!("verify_serve_{}", Uuid::new_v4().simple());
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await?;
    let task = Uuid::new_v4().to_string();
    let binding = Uuid::new_v4().to_string();
    sqlx::raw_sql(&format!(
        "CREATE SCHEMA {schema};
         CREATE TABLE factory_run_bindings (id uuid, org_id text, factory_project_id text,
             session_id text, resource_id text, thread_id text, status text);
         CREATE TABLE scarlett_threads (id text, \"resourceId\" text, metadata jsonb);
         CREATE TABLE source_control_sessions (session_id text, org_id text,
             factory_project_id text, project_repository_id text);
         CREATE TABLE factory_pending_starts (id uuid, claim_generation bigint,
             lease_owner text, status text, lease_expires_at timestamptz);
         INSERT INTO factory_run_bindings VALUES
             ('{binding}', 'local', 'project', 'session', 'project', 'thread', 'active');
         INSERT INTO scarlett_threads VALUES ('thread', 'project', '{{}}');
         INSERT INTO factory_pending_starts VALUES
             ('{task}', 3, 'worker:1', 'leased', now() + interval '10 minutes');"
    ))
    .execute(&pool)
    .await?;
    let mut checkout = provision(
        &pool,
        &RunBinding {
            id: binding,
            session_id: "session".into(),
            resource_id: "project".into(),
            thread_id: "thread".into(),
        },
        &AllowedRoots {
            worktree: lab.file("sandbox"),
            temp: lab.file("sandbox"),
        },
        Some(PublicationLease {
            task_id: task,
            generation: 3,
            worker_id: "worker:1".into(),
            pool: pool.clone(),
        }),
    )
    .await?
    .ok_or("no checkout was provisioned")?;
    let candidate = lab.candidate(&fixed())?;
    let policy = VerifierPolicy::load(&lab.file("policy.json"))?;
    let access = policy.repository(REPOSITORY).ok_or("policy")?.artifact_access()?;
    let patch = ArtifactStore::open(&lab.file("artifacts"))?
        .get_scoped(&candidate.artifact_id, &access)?;
    let tree = checkout.apply_patch(std::str::from_utf8(&patch)?)?;
    assert_eq!(tree, candidate.tree);
    Ok((checkout, tree, pool, schema))
}

async fn drop_schema(pool: sqlx::PgPool, schema: &str) -> TestResult {
    sqlx::raw_sql(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&pool)
        .await?;
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn publication_waits_for_a_receipt_that_the_real_gate_accepts() -> TestResult {
    const NAME: &str = "publication_waits_for_a_receipt_that_the_real_gate_accepts";
    let Some(lab) = child_lab() else {
        let lab = Lab::new()?;
        let serve = lab.serve()?;
        lab.as_server(NAME, "500")?;
        assert_eq!(lab.receipts()?, 2, "one receipt and one signature");
        assert_eq!(fs::read_dir(lab.file("requests"))?.count(), 0);
        assert_eq!(fs::read_dir(lab.file("scratch"))?.count(), 0);
        assert!(serve.terminate()?.success(), "SIGTERM must be a clean stop");
        return Ok(());
    };
    let (checkout, tree, pool, schema) = leased_checkout(&lab).await?;
    let missing = checkout.require_receipt(&tree, BRANCH, "fixture", 2).await;
    assert_eq!(missing, Err("Missing independent tree receipt".into()));
    checkout
        .await_independent_receipt(&tree, BRANCH, "fixture", 2, || async {
            checkout.publication_lease_current().await == Ok(true)
        })
        .await?;
    checkout.require_receipt(&tree, BRANCH, "fixture", 2).await?;
    drop_schema(pool, &schema).await
}

#[tokio::test]
async fn an_absent_verifier_or_cancelled_run_ends_the_wait() -> TestResult {
    const NAME: &str = "an_absent_verifier_or_cancelled_run_ends_the_wait";
    let Some(lab) = child_lab() else {
        return Lab::new()?.as_server(NAME, "2");
    };
    let (checkout, tree, pool, schema) = leased_checkout(&lab).await?;
    let started = Instant::now();
    let error = checkout
        .await_independent_receipt(&tree, BRANCH, "fixture", 2, || async { true })
        .await
        .err()
        .ok_or("a missing verifier must not pass")?;
    assert!(error.contains("within 2 seconds") && error.contains("scarlett-verify"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(fs::read_dir(lab.file("requests"))?.count(), 0);

    let error = checkout
        .await_independent_receipt(&tree, BRANCH, "fixture", 2, || async { false })
        .await
        .err()
        .ok_or("a cancelled run must not pass")?;
    assert!(error.contains("no longer active"), "{error}");
    assert_eq!(fs::read_dir(lab.file("requests"))?.count(), 0);

    // Dropping the turn withdraws the request as well.
    let wait = checkout.await_independent_receipt(&tree, BRANCH, "fixture", 2, || async { true });
    assert!(tokio::time::timeout(Duration::from_millis(500), wait).await.is_err());
    assert_eq!(fs::read_dir(lab.file("requests"))?.count(), 0);
    assert_eq!(
        checkout.require_receipt(&tree, BRANCH, "fixture", 2).await,
        Err("Missing independent tree receipt".into())
    );
    drop_schema(pool, &schema).await
}

#[test]
fn forged_requests_are_rejected_without_a_receipt_and_do_not_stop_the_loop() -> TestResult {
    let lab = Lab::new()?;
    let good = lab.candidate(&fixed())?;
    let forged = |change: &dyn Fn(&mut VerificationRequest)| {
        let mut request = good.clone();
        request.request_id = Uuid::new_v4().simple().to_string();
        change(&mut request);
        request
    };
    let guard = "    #[test]\n    fn guard() {\n        assert_eq!(super::add(2, 0), 2);\n    }\n";
    let mut without_guard = lab.candidate(&fixed().replace(guard, ""))?;
    without_guard.passed = 1;
    let unreviewed = lab.revision("refs/heads/scarlett/unreviewed")?;
    let cases = [
        (forged(&|r| r.tree = "d".repeat(40)), RejectionCode::Tree),
        (
            forged(&|r| r.repository = "https://example.invalid/other.git".into()),
            RejectionCode::Authority,
        ),
        (forged(&|r| r.package = "unlisted".into()), RejectionCode::ManifestPolicy),
        (without_guard, RejectionCode::RequiredTestMissing),
        (forged(&|r| r.base = unreviewed.clone()), RejectionCode::Stale),
        (forged(&|r| r.artifact_id = "e".repeat(64)), RejectionCode::Mismatch),
        (forged(&|r| r.passed = 7), RejectionCode::Mismatch),
        (lab.candidate(&format!("{SOURCE}// Still wrong.\n"))?, RejectionCode::VerificationFailed),
        (forged(&|r| r.branch = "main".into()), RejectionCode::InvalidManifest),
        (forged(&|r| r.expires = 1), RejectionCode::Expiry),
    ];
    let requests = lab.file("requests");
    let malformed = Uuid::new_v4().simple().to_string();
    fs::write(requests.join(format!("{malformed}.request.json")), b"{\"tree\":")?;
    fs::write(requests.join("not-an-id.request.json"), b"{}")?;
    let linked = Uuid::new_v4().simple().to_string();
    symlink(lab.file("keys/verifier.pk8"), requests.join(format!("{linked}.request.json")))?;
    for (request, _) in &cases {
        lab.submit(request)?;
    }

    let _serve = lab.serve()?;
    for (request, expected) in &cases {
        match lab.answer(request)? {
            VerificationAnswer::Rejected { code, .. } => assert_eq!(code, *expected),
            VerificationAnswer::Issued => return Err(format!("{expected:?} was approved").into()),
        }
        assert!(!request_pending(&requests, &request.request_id));
    }
    for id in [&malformed, &linked] {
        assert!(matches!(
            read_answer(&requests, id)?,
            Some(VerificationAnswer::Rejected { code: RejectionCode::InvalidManifest, .. })
        ));
        assert!(!request_pending(&requests, id));
    }
    assert!(!requests.join("not-an-id.request.json").exists());
    assert!(lab.file("keys/verifier.pk8").is_file());
    assert_eq!(lab.receipts()?, 0);

    lab.submit(&good)?;
    assert_eq!(lab.answer(&good)?, VerificationAnswer::Issued);
    assert_eq!(lab.receipts()?, 2);
    Ok(())
}

#[test]
fn a_killed_verifier_repeats_the_unfinished_request() -> TestResult {
    let lab = Lab::new()?;
    let request = lab.candidate(&fixed())?;
    // A receipt half from an interrupted or older run must not block a new one.
    fs::write(lab.file("receipts").join(format!("{}.json", request.tree)), b"partial")?;
    lab.submit(&request)?;
    let serve = lab.serve()?;
    let deadline = Instant::now() + Duration::from_secs(60);
    while fs::read_dir(lab.file("scratch"))?.count() == 0 {
        assert!(Instant::now() < deadline, "verification never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(serve);
    assert!(request_pending(&lab.file("requests"), &request.request_id));
    assert!(read_answer(&lab.file("requests"), &request.request_id)?.is_none());

    let _serve = lab.serve()?;
    assert_eq!(lab.answer(&request)?, VerificationAnswer::Issued);
    assert_eq!(lab.receipts()?, 2);
    assert_eq!(fs::read_dir(lab.file("scratch"))?.count(), 0);
    Ok(())
}

#[test]
fn serve_refuses_unsafe_configuration() -> TestResult {
    let lab = Lab::new()?;
    let refused = |lab: &Lab| -> TestResult<String> {
        let output = lab.serve_command().stderr(Stdio::piped()).output()?;
        assert!(!output.status.success());
        Ok(String::from_utf8(output.stderr)?)
    };
    let mode = |name: &str, mode| fs::set_permissions(lab.file(name), fs::Permissions::from_mode(mode));
    mode("requests", 0o777)?;
    assert!(refused(&lab)?.contains("closed to other accounts"));
    mode("requests", 0o700)?;
    mode("policy.json", 0o666)?;
    assert!(refused(&lab)?.contains("must not be writable"));
    mode("policy.json", 0o600)?;
    mode("keys/verifier.pk8", 0o644)?;
    assert!(refused(&lab)?.contains("0600"));
    mode("keys/verifier.pk8", 0o600)?;
    let _serve = lab.serve()?;
    std::thread::sleep(Duration::from_secs(1));
    assert!(refused(&lab)?.contains("already"));
    Ok(())
}

#[test]
fn stopped_and_withdrawn_jobs_end_early_and_leave_no_scratch() -> TestResult {
    let lab = Lab::new()?;
    let requests = lab.file("requests");
    let slow = fixed().replace(
        "        assert_eq!(super::add(2, 0), 2);",
        "        std::thread::sleep(std::time::Duration::from_secs(120));",
    );
    let started = |lab: &Lab| -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(60);
        while fs::read_dir(lab.file("scratch"))?.count() == 0 {
            assert!(Instant::now() < deadline, "verification never started");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_secs(3));
        Ok(())
    };
    let serve = lab.serve()?;
    let withdrawn = lab.candidate(&slow)?;
    lab.submit(&withdrawn)?;
    started(&lab)?;
    fs::remove_file(requests.join(format!("{}.request.json", withdrawn.request_id)))?;
    let begun = Instant::now();
    let good = lab.candidate(&fixed())?;
    lab.submit(&good)?;
    assert_eq!(lab.answer(&good)?, VerificationAnswer::Issued);
    assert!(begun.elapsed() < Duration::from_secs(90), "the withdrawn job kept running");
    assert!(read_answer(&requests, &withdrawn.request_id)?.is_none());

    let stopped = lab.candidate(&slow)?;
    lab.submit(&stopped)?;
    started(&lab)?;
    assert!(serve.terminate()?.success());
    assert!(request_pending(&requests, &stopped.request_id), "unfinished work must stay queued");
    assert!(read_answer(&requests, &stopped.request_id)?.is_none());
    assert_eq!(fs::read_dir(lab.file("scratch"))?.count(), 0);
    assert_eq!(lab.receipts()?, 2, "only the good candidate has a receipt");
    Ok(())
}

/// The acceptance harness drives this path with a signed caller binding.
#[test]
fn the_one_shot_command_still_verifies_and_signs() -> TestResult {
    let lab = Lab::new()?;
    let request = lab.candidate(&fixed())?;
    let policy = VerifierPolicy::load(&lab.file("policy.json"))?;
    let access = policy.repository(REPOSITORY).ok_or("policy")?.artifact_access()?;
    let caller = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
        .map_err(|error| error.to_string())?;
    fs::write(lab.file("caller.pub"), caller.public_key().as_ref())?;
    let store = ArtifactStore::initialize_with_trusted_caller_authority(
        &lab.file("artifacts"),
        caller.public_key().as_ref(),
    )?;
    let scope = ArtifactAccessScope::new(access.scope().tenant(), access.scope().resource())?;
    let mut input =
        encode_signed_binding(&scope, caller.sign(&signed_scope_payload(&scope)).as_ref())?;
    input.extend(store.get_scoped(&request.artifact_id, &access)?);
    git(&lab.dir, &["clone", "-q", "mirror.git", "checkout"])?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_scarlett-verify"))
        .arg("verify")
        .args(["--base", &request.base, "--tree", &request.tree, "--package", "fixture"])
        .args(["--require-test", "adds_pair", "--generation", "1"])
        .args(["--task-id", &request.task_id, "--branch", BRANCH, "--repository", REPOSITORY])
        .args(["--worker-id", "worker:1", "--author-id", "worker:1"])
        .arg("--checkout")
        .arg(lab.file("checkout"))
        .arg("--cache")
        .arg(lab.file("evidence"))
        .arg("--receipt-dir")
        .arg(lab.file("receipts"))
        .env("SCARLETT_ARTIFACT_CALLER_PUBLIC_KEY", lab.file("caller.pub"))
        .env("SCARLETT_ARTIFACT_STORE", lab.file("artifacts"))
        .env("SCARLETT_VERIFIER_SIGNING_KEY", lab.file("keys/verifier.pk8"))
        .env("SCARLETT_CARGO", env!("CARGO"))
        .env("SCARLETT_RUSTC", Lab::rustc())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child.stdin.take().ok_or("stdin")?.write_all(&input)?;
    let output = child.wait_with_output()?;
    assert!(output.status.success());
    let receipt = fs::read(lab.file("receipts").join(format!("{}.json", request.tree)))?;
    assert_eq!(output.stdout, receipt);
    let evidence: serde_json::Value = serde_json::from_slice(&receipt)?;
    assert_eq!(evidence["passed"], 2);
    assert_eq!(evidence["required_tests"], json!(["adds_pair"]));
    assert!(lab.file("evidence/entries").is_dir(), "evidence cache was not recorded");
    Ok(())
}
