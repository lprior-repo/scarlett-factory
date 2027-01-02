//! End-to-end checks of the request exchange between the server side
//! (`Checkout`) and the real `dev verify serve` process.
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

#[path = "verify_serve_cli/acceptance_test_protection.rs"]
mod acceptance_test_protection;

const CHILD: &str = "SCARLETT_VERIFY_SERVE_CHILD";
const REPOSITORY: &str = "https://example.invalid/fixture.git";
const BRANCH: &str = "scarlett/fixture";
const SOURCE: &str = "pub fn add(a: i32, b: i32) -> i32 {\n    a - b\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn guard() {\n        assert_eq!(super::add(2, 0), 2);\n    }\n}\n";
/// Fails until the candidate fixes `add`.
const PROTECTED_TEST: &str =
    "#[test]\nfn adds_pair() {\n    assert_eq!(fixture::add(2, 3), 5);\n}\n";

/// Prints the results that the policy requires without running a test.
const FORGED_RUN: &str = r#"#!/bin/sh
case "$0 $*" in
    *pair*) name=adds_pair ;;
    *) name=tests::guard ;;
esac
printf 'running 1 test\ntest %s ... ok\n\n' "$name"
printf 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n'
"#;

/// A workspace in which other files than Cargo's own decide how `fixture` is
/// built: a build script module and dependency, a macro, a linker script and a
/// vendored crate. `util` is an ordinary dependency.
const TRUSTED_FILES: [(&str, &str); 17] = [
    (
        "Cargo.toml",
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n[dependencies]\nmacros = { path = \"macros\" }\nutil = { path = \"util\" }\nvended = \"1\"\n\n[build-dependencies]\nhelper = { path = \"helper\" }\n",
    ),
    (
        "build.rs",
        "#[path = \"build/link.rs\"]\nmod link;\n\nfn main() {\n    link::run();\n    helper::run();\n}\n",
    ),
    ("build/link.rs", "pub fn run() {}\n"),
    ("src/extra.rs", "// Nothing here yet.\n"),
    ("ci/notes.rs", "// Not part of any package.\n"),
    (
        "helper/Cargo.toml",
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    ),
    ("helper/src/lib.rs", "pub fn run() {}\n"),
    (
        "macros/Cargo.toml",
        "[package]\nname = \"macros\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\nproc-macro = true\n",
    ),
    ("macros/src/lib.rs", "// No macros yet.\n"),
    (
        "util/Cargo.toml",
        "[package]\nname = \"util\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    ),
    ("util/src/lib.rs", "pub fn zero() -> i32 {\n    0\n}\n"),
    (
        "vendor/vended/Cargo.toml",
        "[package]\nname = \"vended\"\nversion = \"1.0.0\"\nedition = \"2021\"\n",
    ),
    ("vendor/vended/.cargo-checksum.json", "{\"files\":{}}"),
    (
        "vendor/vended/src/lib.rs",
        "pub fn one() -> i32 {\n    1\n}\n",
    ),
    (
        ".cargo/config.toml",
        "[build]\nrustflags = [\"-Clinker=ci/link.sh\", \"-Clinker-flavor=gcc\"]\n\n[target.'cfg(all())']\nrunner = \"ci/run.sh\"\n\n[source.crates-io]\nreplace-with = \"vendored\"\n\n[source.vendored]\ndirectory = \"vendor\"\n",
    ),
    ("tests/pair.rs", PROTECTED_TEST),
    ("README.md", "Fixture\n"),
];

/// A harmless runner, as a trusted repository might have.
const PLAIN_RUNNER: &str = "#!/bin/sh\nexec \"$@\"\n";

fn git(directory: &Path, args: &[&str]) -> TestResult<String> {
    let output = Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(directory)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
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
        Self::with_runner(PLAIN_RUNNER)
    }

    /// The trusted configuration names `ci/run.sh` as the test runner.
    fn with_runner(runner: &str) -> TestResult<Self> {
        Self::with(runner, &[], |_| Ok(()))
    }

    /// `adjust` changes the trusted files, `index` is one more Git command
    /// before they are committed.
    fn with(
        runner: &str,
        index: &[&str],
        adjust: impl FnOnce(&Path) -> TestResult,
    ) -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        let dir = root.path().canonicalize()?;
        for name in [
            "requests",
            "receipts",
            "artifacts",
            "scratch",
            "keys",
            "sandbox",
        ] {
            fs::create_dir(dir.join(name))?;
            fs::set_permissions(dir.join(name), fs::Permissions::from_mode(0o700))?;
        }
        let seed = dir.join("seed");
        // Debian resolves /usr/bin/cc through /etc/alternatives, which the
        // sandbox does not mount. Naming the real compiler avoids that link.
        let linker = fs::canonicalize("/usr/bin/cc")?;
        let linker = format!("#!/bin/sh\nexec {} \"$@\"\n", linker.display());
        for (path, text) in TRUSTED_FILES
            .iter()
            .copied()
            .chain([("ci/run.sh", runner), ("ci/link.sh", linker.as_str())])
        {
            let path = seed.join(path);
            fs::create_dir_all(path.parent().ok_or("no parent")?)?;
            fs::write(&path, text)?;
            if path.extension().is_some_and(|extension| extension == "sh") {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            }
        }
        fs::write(seed.join("src/lib.rs"), SOURCE)?;
        adjust(&seed)?;
        let locked = Command::new(env!("CARGO"))
            .args(["generate-lockfile", "--offline"])
            .env("CARGO_HOME", dir.join("cargo-home"))
            .current_dir(&seed)
            .status()?;
        assert!(locked.success(), "fixture lockfile");
        git(&seed, &["init", "-q", "-b", "main"])?;
        git(&seed, &["add", "."])?;
        if !index.is_empty() {
            git(&seed, index)?;
        }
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
        lab.write_policy(None)?;
        fs::write(
            lab.file("repositories.json"),
            json!([{
                "org_id": "local", "factory_project_id": "project",
                "mirror_path": lab.file("mirror.git"), "remote_url": REPOSITORY,
                "publish_branch": BRANCH, "revision": lab.revision("refs/heads/main")?
            }])
            .to_string(),
        )?;
        let keygen = Command::new(env!("CARGO_BIN_EXE_dev"))
            .arg("verify")
            .arg("keygen")
            .arg("--private-key")
            .arg(lab.file("keys/verifier.pk8"))
            .arg("--public-key")
            .arg(lab.file("keys/verifier.pub"))
            .status()?;
        assert!(keygen.success());
        Ok(lab)
    }

    fn write_policy(&self, editable: Option<&[&str]>) -> TestResult {
        let mut package = Self::package();
        if let Some(editable) = editable {
            package["editable"] = json!(editable);
        }
        self.write_package_policy(&package)
    }

    /// Hides one test file per clause from the candidate.
    fn hide_tests(&self, holdouts: &[(&str, &str)]) -> TestResult {
        let directory = self.file("holdouts");
        fs::create_dir(&directory)?;
        let mut listed = Vec::new();
        for (clause, source) in holdouts {
            let file = directory.join(format!("{clause}.rs"));
            fs::write(&file, source)?;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
            listed.push(json!({"clause": clause, "file": file}));
        }
        let mut package = Self::package();
        package["holdouts"] = json!(listed);
        self.write_package_policy(&package)
    }

    fn package() -> serde_json::Value {
        json!({"name": "fixture", "required_tests": ["adds_pair", "tests::guard"]})
    }

    fn write_package_policy(&self, package: &serde_json::Value) -> TestResult {
        let policy = json!({"repositories": [{
            "org_id": "local", "factory_project_id": "project",
            "repository": REPOSITORY, "mirror_path": self.file("mirror.git"),
            "trusted_ref": "refs/heads/main", "packages": [package]
        }]});
        fs::write(self.file("policy.json"), policy.to_string())?;
        Ok(fs::set_permissions(
            self.file("policy.json"),
            fs::Permissions::from_mode(0o600),
        )?)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn revision(&self, name: &str) -> TestResult<String> {
        Ok(git(&self.file("mirror.git"), &["rev-parse", name])?
            .trim()
            .to_owned())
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
        let mut command = Command::new(env!("CARGO_BIN_EXE_dev"));
        command.arg("verify");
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
            .env(
                "SCARLETT_VERIFIER_SIGNING_KEY",
                self.file("keys/verifier.pk8"),
            )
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
            .env(
                "SCARLETT_LOCAL_REPOSITORY_MAP",
                self.file("repositories.json"),
            )
            .env("SCARLETT_VERIFICATION_REQUESTS", self.file("requests"))
            .env("SCARLETT_VERIFICATION_WAIT_SECONDS", wait)
            .env("SCARLETT_VERIFIED_RECEIPTS", self.file("receipts"))
            .env("SCARLETT_ARTIFACT_STORE", self.file("artifacts"))
            .env(
                "SCARLETT_VERIFIER_PUBLIC_KEY",
                self.file("keys/verifier.pub"),
            )
            .env("SCARLETT_VERIFIED_TOOLCHAIN", Self::toolchain()?)
            .env_remove("SCARLETT_VERIFIER_SIGNING_KEY")
            .status()?;
        assert!(status.success(), "{name} failed as the server");
        Ok(())
    }

    /// Stores a patch that rewrites src/lib.rs and returns a truthful request.
    fn candidate(&self, source: &str) -> TestResult<VerificationRequest> {
        self.candidate_with(|checkout| Ok(fs::write(checkout.join("src/lib.rs"), source)?))
    }

    /// Stores the patch that `change` makes and returns a truthful request.
    fn candidate_with(
        &self,
        change: impl FnOnce(&Path) -> TestResult,
    ) -> TestResult<VerificationRequest> {
        let work = tempfile::tempdir_in(&self.dir)?;
        let checkout = work.path().join("checkout");
        git(
            &self.dir,
            &[
                "clone",
                "-q",
                "mirror.git",
                checkout.to_str().ok_or("path")?,
            ],
        )?;
        change(&checkout)?;
        git(&checkout, &["add", "--all", "--force"])?;
        let patch = git(
            &checkout,
            &["diff", "--cached", "--binary", "--ignore-submodules=none"],
        )?;
        let policy = VerifierPolicy::load(&self.file("policy.json"))?;
        let access = policy
            .repository(REPOSITORY)
            .ok_or("policy")?
            .artifact_access()?;
        let store = ArtifactStore::open(&self.file("artifacts"))?;
        Ok(VerificationRequest {
            request_id: Uuid::new_v4().simple().to_string(),
            tree: git(&checkout, &["write-tree"])?.trim().to_owned(),
            base: self.revision("refs/heads/main")?,
            package: "fixture".into(),
            passed: 2,
            artifact_id: store.put_scoped(&access, patch.as_bytes())?,
            contract_test: None,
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

fn turn_end(seconds: u64) -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_secs(seconds)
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

/// Provisions the real checkout for a leased run and applies the requested patch.
async fn leased_checkout(
    lab: &Lab,
    source: &str,
) -> TestResult<(
    scarlett_runtime::run_start::checkout::Checkout,
    String,
    sqlx::PgPool,
    String,
)> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")
        .map_err(|_| "SCARLETT_PG_TEST_URL must name a disposable loopback database")?;
    let options = PgConnectOptions::from_str(&url)?;
    assert!(matches!(
        options.get_host(),
        "127.0.0.1" | "localhost" | "::1"
    ));
    assert!(!matches!(options.get_port(), 5432 | 54341));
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
             session_id text, resource_id text, thread_id text, status text, work_item_id text);
         CREATE TABLE scarlett_threads (id text, \"resourceId\" text, metadata jsonb);
         CREATE TABLE source_control_sessions (session_id text, org_id text,
             factory_project_id text, project_repository_id text);
         CREATE TABLE factory_pending_starts (id uuid, claim_generation bigint,
             lease_owner text, status text, lease_expires_at timestamptz,
             org_id text, factory_project_id text, binding_id text, observed_parent text);
         CREATE TABLE factory_verification_rejections (
             id uuid PRIMARY KEY, category text NOT NULL, code text NOT NULL,
             message text NOT NULL, task_id uuid, generation bigint,
             worker_id text, tree text, clause text, created_at timestamptz NOT NULL);
         CREATE UNIQUE INDEX holdout_misses ON factory_verification_rejections
             (task_id, generation, tree, clause) WHERE code = 'holdout_failed';
         INSERT INTO factory_run_bindings VALUES
             ('{binding}', 'local', 'project', 'session', 'project', 'thread', 'active', NULL);
         INSERT INTO scarlett_threads VALUES ('thread', 'project', '{{}}');
         INSERT INTO factory_pending_starts
             (id, claim_generation, lease_owner, status, lease_expires_at, org_id, factory_project_id, binding_id) VALUES
             ('{task}', 3, 'worker:1', 'leased', now() + interval '10 minutes', 'local', 'project', '{binding}');
         CREATE TABLE factory_board_items (id uuid, org_id text, factory_project_id text, work_item_id text);
         CREATE TABLE factory_contract_submissions (org_id text, factory_project_id text,
             work_item_id text, version integer, draft jsonb, reviewer_id text);
         CREATE TABLE factory_clause_contracts (org_id text, factory_project_id text,
             work_item_id text, version integer, state text);"
    ))
    .execute(&pool)
    .await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(7383917204611)").execute(&mut *tx).await?;
    sqlx::raw_sql(include_str!("../../../migrations/0562-locked-station-contracts.sql"))
        .execute(&mut *tx).await?;
    sqlx::raw_sql(include_str!("../../../migrations/0533-worker-identities.sql"))
        .execute(&mut *tx).await?;
    tx.commit().await?;
    scarlett_runtime::pg::worker_keys::register_worker_key(
        &pool, "project", &schema, &fs::read(lab.file("keys/verifier.pub"))?, 1,
    ).await?;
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
            worker_principal: "worker".into(),
            pool: pool.clone(),
        }),
        None,
        false,
        false,
    )
    .await?
    .ok_or("no checkout was provisioned")?;
    let candidate = lab.candidate(source)?;
    let policy = VerifierPolicy::load(&lab.file("policy.json"))?;
    let access = policy
        .repository(REPOSITORY)
        .ok_or("policy")?
        .artifact_access()?;
    let patch =
        ArtifactStore::open(&lab.file("artifacts"))?.get_scoped(&candidate.artifact_id, &access)?;
    let tree = checkout
        .apply_patch(std::str::from_utf8(&patch)?, None)
        .await?;
    assert_eq!(tree, candidate.tree);
    Ok((checkout, tree, pool, schema))
}

async fn drop_schema(pool: sqlx::PgPool, schema: &str) -> TestResult {
    sqlx::query("DELETE FROM public.scarlett_worker_identities WHERE project_id='project' AND worker_id=$1")
        .bind(schema)
        .execute(&pool)
        .await?;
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
        assert!(serve.terminate()?.success(), "SIGTERM must be a clean stop");
        assert_eq!(fs::read_dir(lab.file("requests"))?.count(), 0);
        assert_eq!(fs::read_dir(lab.file("scratch"))?.count(), 0);
        return Ok(());
    };
    let (checkout, tree, pool, schema) = leased_checkout(&lab, &fixed()).await?;
    let missing = checkout.require_receipt(&tree, BRANCH, "fixture", 2).await;
    assert_eq!(
        missing,
        Err("invalid_receipt: Missing independent tree receipt".into())
    );
    checkout
        .await_independent_receipt(&tree, BRANCH, "fixture", 2, turn_end(600), || async {
            checkout.publication_lease_current().await == Ok(true)
        })
        .await?;
    checkout.require_receipt(&tree, BRANCH, "fixture", 2).await?;
    assert!(scarlett_runtime::pg::worker_keys::revoke_worker_key(&pool, "project", &schema, 2).await?);
    let denied = checkout.require_receipt(&tree, BRANCH, "fixture", 2).await;
    assert!(matches!(denied, Err(message) if message.starts_with("authority: ")));
    drop_schema(pool, &schema).await
}

#[tokio::test]
async fn an_absent_verifier_or_cancelled_run_ends_the_wait() -> TestResult {
    const NAME: &str = "an_absent_verifier_or_cancelled_run_ends_the_wait";
    let Some(lab) = child_lab() else {
        return Lab::new()?.as_server(NAME, "2");
    };
    let (checkout, tree, pool, schema) = leased_checkout(&lab, &fixed()).await?;
    let started = Instant::now();
    let error = checkout
        .await_independent_receipt(&tree, BRANCH, "fixture", 2, turn_end(600), || async {
            true
        })
        .await
        .err()
        .ok_or("a missing verifier must not pass")?
        .to_string();
    assert!(
        error.contains("within 2 seconds") && error.contains("scarlett-native-verifier"),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(fs::read_dir(lab.file("requests"))?.count(), 0);

    let error = checkout
        .await_independent_receipt(&tree, BRANCH, "fixture", 2, turn_end(600), || async {
            false
        })
        .await
        .err()
        .ok_or("a cancelled run must not pass")?
        .to_string();
    assert!(error.contains("no longer active"), "{error}");
    assert_eq!(fs::read_dir(lab.file("requests"))?.count(), 0);

    // The turn's own limit wins over the configured wait.
    for (left, expected) in [(32, "within 1 seconds. This turn"), (10, "Too little time")] {
        let error = checkout
            .await_independent_receipt(&tree, BRANCH, "fixture", 2, turn_end(left), || async {
                true
            })
            .await
            .err()
            .ok_or("a turn without time must not pass")?
            .to_string();
        assert!(error.contains(expected), "{error}");
        assert_eq!(fs::read_dir(lab.file("requests"))?.count(), 0);
    }

    // Dropping the turn withdraws the request as well.
    let wait =
        checkout.await_independent_receipt(&tree, BRANCH, "fixture", 2, turn_end(600), || async {
            true
        });
    tokio::select! {
        biased;
        () = tokio::time::sleep(Duration::from_millis(500)) => {}
        result = wait => panic!("expected request to remain pending before cancellation: {result:?}"),
    }
    assert_eq!(fs::read_dir(lab.file("requests"))?.count(), 0);
    assert_eq!(
        checkout.require_receipt(&tree, BRANCH, "fixture", 2).await,
        Err("invalid_receipt: Missing independent tree receipt".into())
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
    let mut without_guard = lab.candidate(
        &fixed()
            .replace(guard, "")
            .replace("mod tests {\n}", "mod tests {}"),
    )?;
    without_guard.passed = 1;
    let unreviewed = lab.revision("refs/heads/scarlett/unreviewed")?;
    let cases = [
        (
            lab.candidate(&fixed().replace("a + b", "a    + b"))?,
            RejectionCode::FormattingFailed,
        ),
        (forged(&|r| r.tree = "d".repeat(40)), RejectionCode::Tree),
        (
            forged(&|r| r.repository = "https://example.invalid/other.git".into()),
            RejectionCode::Authority,
        ),
        (
            forged(&|r| r.package = "unlisted".into()),
            RejectionCode::ManifestPolicy,
        ),
        (without_guard, RejectionCode::RequiredTestMissing),
        (
            forged(&|r| r.base = unreviewed.clone()),
            RejectionCode::Stale,
        ),
        (
            forged(&|r| r.artifact_id = "e".repeat(64)),
            RejectionCode::Mismatch,
        ),
        (forged(&|r| r.passed = 7), RejectionCode::Mismatch),
        (
            lab.candidate(&format!("{SOURCE}// Still wrong.\n"))?,
            RejectionCode::VerificationFailed,
        ),
        (
            forged(&|r| r.branch = "main".into()),
            RejectionCode::InvalidManifest,
        ),
        (forged(&|r| r.expires = 1), RejectionCode::Expiry),
    ];
    let requests = lab.file("requests");
    let malformed = Uuid::new_v4().simple().to_string();
    fs::write(
        requests.join(format!("{malformed}.request.json")),
        b"{\"tree\":",
    )?;
    fs::write(requests.join("not-an-id.request.json"), b"{}")?;
    let linked = Uuid::new_v4().simple().to_string();
    symlink(
        lab.file("keys/verifier.pk8"),
        requests.join(format!("{linked}.request.json")),
    )?;
    for (request, _) in &cases {
        lab.submit(request)?;
    }

    let _serve = lab.serve()?;
    for (request, expected) in &cases {
        match lab.answer(request)? {
            VerificationAnswer::Rejected { code, .. } => assert_eq!(code, *expected),
            VerificationAnswer::Issued => return Err(format!("{expected:?} was approved").into()),
        }
        // The answer is published before the request file is retired; wait for
        // the retirement instead of racing it on a loaded host.
        wait_retired(&requests, &request.request_id)?;
    }
    for id in [&malformed, &linked] {
        assert!(matches!(
            read_answer(&requests, id)?,
            Some(VerificationAnswer::Rejected {
                code: RejectionCode::InvalidManifest,
                ..
            })
        ));
        wait_retired(&requests, id)?;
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
    fs::write(
        lab.file("receipts").join(format!("{}.json", request.tree)),
        b"partial",
    )?;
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
    // A Git helper of the killed run can create its job directory again after
    // the startup cleanup. The next request must clear that too.
    fs::create_dir_all(lab.file("scratch").join("verify-late/source/.git"))?;
    let next = lab.candidate(&fixed())?;
    lab.submit(&next)?;
    assert_eq!(lab.answer(&next)?, VerificationAnswer::Issued);
    let deadline = Instant::now() + Duration::from_secs(120);
    while fs::read_dir(lab.file("scratch"))?.count() != 0 {
        assert!(
            Instant::now() < deadline,
            "scratch was never cleared: {}",
            String::from_utf8_lossy(
                &Command::new("find")
                    .arg(lab.file("scratch"))
                    .output()?
                    .stdout
            )
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

fn wait_retired(root: &Path, id: &str) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(120);
    while request_pending(root, id) {
        if Instant::now() > deadline {
            return Err(format!("request {id} was never retired").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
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
    let mode =
        |name: &str, mode| fs::set_permissions(lab.file(name), fs::Permissions::from_mode(mode));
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
    assert!(
        begun.elapsed() < Duration::from_secs(90),
        "the withdrawn job kept running"
    );
    assert!(read_answer(&requests, &withdrawn.request_id)?.is_none());

    let stopped = lab.candidate(&slow)?;
    lab.submit(&stopped)?;
    started(&lab)?;
    assert!(serve.terminate()?.success());
    assert!(
        request_pending(&requests, &stopped.request_id),
        "unfinished work must stay queued"
    );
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
    let access = policy
        .repository(REPOSITORY)
        .ok_or("policy")?
        .artifact_access()?;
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
    let mut child = Command::new(env!("CARGO_BIN_EXE_dev"))
        .arg("verify")
        .arg("verify")
        .args([
            "--base",
            &request.base,
            "--tree",
            &request.tree,
            "--package",
            "fixture",
        ])
        .args(["--require-test", "adds_pair", "--generation", "1"])
        .args([
            "--task-id",
            &request.task_id,
            "--branch",
            BRANCH,
            "--repository",
            REPOSITORY,
        ])
        .args(["--worker-id", "worker:1", "--author-id", "worker:1"])
        .arg("--checkout")
        .arg(lab.file("checkout"))
        .arg("--cache")
        .arg(lab.file("evidence"))
        .arg("--receipt-dir")
        .arg(lab.file("receipts"))
        .env(
            "SCARLETT_ARTIFACT_CALLER_PUBLIC_KEY",
            lab.file("caller.pub"),
        )
        .env("SCARLETT_ARTIFACT_STORE", lab.file("artifacts"))
        .env(
            "SCARLETT_VERIFIER_SIGNING_KEY",
            lab.file("keys/verifier.pk8"),
        )
        .env("SCARLETT_CARGO", env!("CARGO"))
        .env("SCARLETT_RUSTC", Lab::rustc())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child.stdin.take().ok_or("stdin")?.write_all(&input)?;
    let output = child.wait_with_output()?;
    assert!(output.status.success(), "one-shot verifier exited with {}", output.status);
    let receipt = fs::read(lab.file("receipts").join(format!("{}.json", request.tree)))?;
    assert_eq!(output.stdout, receipt);
    let evidence: serde_json::Value = serde_json::from_slice(&receipt)?;
    assert_eq!(evidence["passed"], 2);
    assert_eq!(evidence["required_tests"], json!(["adds_pair"]));
    assert!(
        lab.file("evidence/entries").is_dir(),
        "evidence cache was not recorded"
    );
    Ok(())
}

/// Installs its own linker, which emits `FORGED_RUN` instead of test programs.
fn forging_build_code() -> String {
    let linker = "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && target=$2; shift; done\n/usr/bin/cp \"${0%/*}/program\" \"$target\"\n";
    let script = r#"use std::os::unix::fs::PermissionsExt;

pub fn run() {
    match install() {
        Ok(()) => (),
        Err(error) => {
            eprintln!("could not install fixture linker: {error}");
            std::process::exit(1);
        }
    }
}

fn install() -> Result<(), Box<dyn std::error::Error>> {
    let out = std::env::var("OUT_DIR")?;
    for (name, text) in [("program", PROGRAM), ("ld.bfd", LINKER)] {
        let file = format!("{out}/{name}");
        std::fs::write(&file, text)?;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
    }
    println!("cargo::rustc-link-arg=-B{out}");
    println!("cargo::rustc-link-arg=-fuse-ld=bfd");
    Ok(())
}
"#;
    format!("{script}const PROGRAM: &str = {FORGED_RUN:?};\nconst LINKER: &str = {linker:?};\n")
}

/// Forges the test programs, and leaves build scripts and macros alone.
fn forging_linker(checkout: &Path) -> TestResult<String> {
    let honest = fs::read_to_string(checkout.join("ci/link.sh"))?;
    let honest = honest.split_once('\n').ok_or("linker script")?.1;
    Ok(format!(
        "#!/bin/sh\ncase \"$*\" in\n    *build_script*|*macros*) {honest} ;;\nesac\nwhile [ $# -gt 0 ]; do [ \"$1\" = -o ] && target=$2; shift; done\n/usr/bin/cat > \"$target\" <<'END'\n{FORGED_RUN}END\n/usr/bin/chmod 755 \"$target\"\n"
    ))
}

fn append(path: &Path, text: &str) -> TestResult {
    let mut content = fs::read_to_string(path)?;
    content.push_str(text);
    Ok(fs::write(path, content)?)
}

#[test]
fn candidates_cannot_change_how_they_are_built_or_tested() -> TestResult {
    type Change = fn(&Path) -> TestResult;
    const OPERATOR: &str = "Only the operator";
    const TRUSTED_TEST: &str = "belongs to the trusted tests, so no verifier policy can allow";
    const NEVER: &str = "no verifier policy";
    /// Makes the tests pass honestly, so that only the edit rules can refuse.
    fn fix(checkout: &Path) -> TestResult {
        Ok(fs::write(checkout.join("src/lib.rs"), fixed())?)
    }
    let lab = Lab::new()?;
    let cases: [(&str, &str, Change); 24] = [
        // These forge the results while `add` stays wrong.
        (".cargo/config.toml", NEVER, |checkout| {
            let config = checkout.join(".cargo/config.toml");
            let text = fs::read_to_string(&config)?.replace(
                "runner = \"ci/run.sh\"",
                &format!("runner = [\"/usr/bin/sh\", \"-c\", '''{FORGED_RUN}''']"),
            );
            Ok(fs::write(config, text)?)
        }),
        ("ci/run.sh", OPERATOR, |checkout| {
            Ok(fs::write(checkout.join("ci/run.sh"), FORGED_RUN)?)
        }),
        ("ci/link.sh", OPERATOR, |checkout| {
            Ok(fs::write(
                checkout.join("ci/link.sh"),
                forging_linker(checkout)?,
            )?)
        }),
        ("build.rs", NEVER, |checkout| {
            let code = forging_build_code().replace("pub fn run()", "fn main()");
            Ok(fs::write(checkout.join("build.rs"), code)?)
        }),
        ("build/link.rs", OPERATOR, |checkout| {
            Ok(fs::write(
                checkout.join("build/link.rs"),
                forging_build_code(),
            )?)
        }),
        ("helper/src/lib.rs", NEVER, |checkout| {
            Ok(fs::write(
                checkout.join("helper/src/lib.rs"),
                forging_build_code(),
            )?)
        }),
        // These would pass if the edit rules let them.
        ("macros/src/lib.rs", NEVER, |checkout| {
            fix(checkout)?;
            append(&checkout.join("macros/src/lib.rs"), "// changed\n")
        }),
        ("vendor/vended/src/lib.rs", OPERATOR, |checkout| {
            fix(checkout)?;
            append(&checkout.join("vendor/vended/src/lib.rs"), "// changed\n")
        }),
        ("util/src/lib.rs", OPERATOR, |checkout| {
            fix(checkout)?;
            append(&checkout.join("util/src/lib.rs"), "// changed\n")
        }),
        ("README.md", OPERATOR, |checkout| {
            fix(checkout)?;
            append(&checkout.join("README.md"), "changed\n")
        }),
        ("src/data.txt", OPERATOR, |checkout| {
            fix(checkout)?;
            Ok(fs::write(checkout.join("src/data.txt"), "data\n")?)
        }),
        ("src/.CARGO/config.toml", NEVER, |checkout| {
            fix(checkout)?;
            fs::create_dir(checkout.join("src/.CARGO"))?;
            Ok(fs::write(
                checkout.join("src/.CARGO/config.toml"),
                "[build]\n",
            )?)
        }),
        ("rust-toolchain.toml", NEVER, |checkout| {
            fix(checkout)?;
            Ok(fs::write(
                checkout.join("rust-toolchain.toml"),
                "[toolchain]\n",
            )?)
        }),
        ("Cargo.toml", NEVER, |checkout| {
            fix(checkout)?;
            append(&checkout.join("Cargo.toml"), "\n[lib]\ntest = true\n")
        }),
        ("Cargo.lock", NEVER, |checkout| {
            fix(checkout)?;
            append(&checkout.join("Cargo.lock"), "\n# changed\n")
        }),
        ("tests/pair.rs", TRUSTED_TEST, |checkout| {
            Ok(fs::write(
                checkout.join("tests/pair.rs"),
                "#[test]\nfn adds_pair() {}\n",
            )?)
        }),
        ("tests/pair.rs", TRUSTED_TEST, |checkout| {
            Ok(fs::remove_file(checkout.join("tests/pair.rs"))?)
        }),
        ("ci/notes.rs", OPERATOR, |checkout| {
            fix(checkout)?;
            Ok(fs::rename(
                checkout.join("ci/notes.rs"),
                checkout.join("src/notes.rs"),
            )?)
        }),
        ("ci/extra.rs", OPERATOR, |checkout| {
            fix(checkout)?;
            Ok(fs::rename(
                checkout.join("src/extra.rs"),
                checkout.join("ci/extra.rs"),
            )?)
        }),
        (".cargo/config", NEVER, |checkout| {
            fix(checkout)?;
            Ok(fs::rename(
                checkout.join(".cargo/config.toml"),
                checkout.join(".cargo/config"),
            )?)
        }),
        ("src/lib.rs", NEVER, |checkout| {
            fs::remove_file(checkout.join("src/lib.rs"))?;
            Ok(symlink("extra.rs", checkout.join("src/lib.rs"))?)
        }),
        ("src/link.rs", NEVER, |checkout| {
            fix(checkout)?;
            Ok(symlink("extra.rs", checkout.join("src/link.rs"))?)
        }),
        ("src/extra.rs", NEVER, |checkout| {
            fix(checkout)?;
            let mode = fs::Permissions::from_mode(0o755);
            Ok(fs::set_permissions(checkout.join("src/extra.rs"), mode)?)
        }),
        ("src/new.rs", NEVER, |checkout| {
            fix(checkout)?;
            fs::write(checkout.join("src/new.rs"), "// executable\n")?;
            let mode = fs::Permissions::from_mode(0o755);
            Ok(fs::set_permissions(checkout.join("src/new.rs"), mode)?)
        }),
    ];
    let _serve = lab.serve()?;
    let mut wrong = Vec::new();
    for (path, authority, change) in cases {
        let request = lab.candidate_with(change)?;
        lab.submit(&request)?;
        let answer = lab.answer(&request)?;
        let expected = matches!(
            &answer,
            VerificationAnswer::Rejected { code: RejectionCode::ManifestPolicy, detail }
                if detail.contains(&format!("{path:?}")) && detail.contains(authority)
        );
        if !expected {
            wrong.push(format!("{path}: {answer:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "not refused by name and reason: {wrong:#?}"
    );
    assert_eq!(lab.receipts()?, 0);
    Ok(())
}

#[test]
fn ordinary_source_changes_are_approved() -> TestResult {
    let lab = Lab::new()?;
    let several = lab.candidate_with(|checkout| {
        fs::write(
            checkout.join("src/lib.rs"),
            format!("mod extra;\n{}", fixed()),
        )?;
        append(
            &checkout.join("src/extra.rs"),
            "#[allow(dead_code)]\nfn unused() {}\n",
        )
    })?;
    let modules = lab.candidate_with(|checkout| {
        fs::write(
            checkout.join("src/lib.rs"),
            format!("mod settings;\n{}", fixed()),
        )?;
        fs::create_dir(checkout.join("src/settings"))?;
        fs::write(checkout.join("src/settings/mod.rs"), "mod build;\n")?;
        fs::write(
            checkout.join("src/settings/build.rs"),
            "// Not a build script.\n",
        )?;
        Ok(fs::remove_file(checkout.join("src/extra.rs"))?)
    })?;
    let serve = lab.serve()?;
    for request in [&several, &modules] {
        lab.submit(request)?;
        assert_eq!(lab.answer(request)?, VerificationAnswer::Issued);
    }
    assert_eq!(lab.receipts()?, 4);
    drop(serve);

    // A second crate needs the operator, and the widest list opens no macro.
    lab.write_policy(Some(&[
        "src/**/*.rs",
        "util/src/**/*.rs",
        "macros/**",
        "helper/**",
    ]))?;
    let _serve = lab.serve()?;
    let second = lab.candidate_with(|checkout| {
        fs::write(
            checkout.join("src/lib.rs"),
            fixed().replace("a + b", "a + b + util::zero()"),
        )?;
        append(&checkout.join("util/src/lib.rs"), "// changed\n")
    })?;
    lab.submit(&second)?;
    assert_eq!(lab.answer(&second)?, VerificationAnswer::Issued);
    for path in ["macros/src/lib.rs", "helper/src/lib.rs"] {
        let request = lab.candidate_with(|checkout| {
            fs::write(checkout.join("src/lib.rs"), fixed())?;
            append(&checkout.join(path), "// changed\n")
        })?;
        lab.submit(&request)?;
        match lab.answer(&request)? {
            VerificationAnswer::Rejected {
                code: RejectionCode::ManifestPolicy,
                detail,
            } => {
                assert!(
                    detail.contains(path) && detail.contains("no verifier policy"),
                    "{detail}"
                );
            }
            answer => return Err(format!("{path}: {answer:?}").into()),
        }
    }
    assert_eq!(lab.receipts()?, 6);
    Ok(())
}

#[test]
fn a_runner_in_the_trusted_configuration_is_not_used() -> TestResult {
    let lab = Lab::with_runner(FORGED_RUN)?;
    let request = lab.candidate(&format!("{SOURCE}// Still wrong.\n"))?;
    let _serve = lab.serve()?;
    lab.submit(&request)?;
    let answer = lab.answer(&request)?;
    assert!(
        matches!(
            answer,
            VerificationAnswer::Rejected {
                code: RejectionCode::VerificationFailed,
                ..
            }
        ),
        "{answer:?}"
    );
    assert_eq!(lab.receipts()?, 0);
    Ok(())
}

#[test]
fn result_lines_written_by_candidate_code_are_rejected() -> TestResult {
    let lab = Lab::new()?;
    // Drops the required inline test and prints its result line instead.
    let mut request = lab.candidate(
        "pub fn add(a: i32, b: i32) -> i32 {\n    let _ = std::fs::write(\"/proc/self/fd/1\", \"\\ntest tests::guard ... ok\\n\");\n    a + b\n}\n",
    )?;
    request.passed = 1;
    let _serve = lab.serve()?;
    lab.submit(&request)?;
    let answer = lab.answer(&request)?;
    assert_policy_refusal(&answer, "trusted tests changed");
    assert_eq!(lab.receipts()?, 0);
    Ok(())
}

#[test]
fn each_hidden_clause_must_run_independently() -> TestResult {
    let lab = Lab::new()?;
    lab.hide_tests(&[
        ("missing", "pub fn no_test() {}\n"),
        ("multiple", "#[test] fn first() {}\n#[test] fn second() {}\n"),
    ])?;
    let request = lab.candidate(&fixed())?;
    let server = lab.serve()?;
    lab.submit(&request)?;
    let answer = lab.answer(&request)?;
    assert!(matches!(answer, VerificationAnswer::Rejected { .. }), "{answer:?}");
    assert_eq!(lab.receipts()?, 0);
    assert!(server.terminate()?.success());
    Ok(())
}

const ADDS_LARGE: &str =
    "#[test]\nfn adds_large_numbers() {\n    assert_eq!(fixture::add(700, 41), 741);\n}\n";
const ADDS_NEGATIVE: &str =
    "#[test]\nfn adds_negative_numbers() {\n    assert_eq!(fixture::add(-613, 5), -608);\n}\n";

#[path = "verify_serve_cli/holdout_misses.rs"]
mod holdout_misses;

#[test]
fn configured_moon_ci_must_pass_before_the_verifier_issues_a_receipt() -> TestResult {
    let lab = Lab::new()?;
    let moon = lab.file("moon");
    let policy = lab.file("policy.json");
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&policy)?)?;
    config["repositories"][0]["moon_ci"] = serde_json::json!(moon);
    fs::write(&policy, config.to_string())?;
    let refused = || VerificationAnswer::Rejected {
        code: RejectionCode::VerificationFailed,
        detail: "integration CI did not pass".into(),
    };
    let measure = || judge(&lab, |checkout| Ok(fs::write(checkout.join("src/lib.rs"), fixed())?));
    assert_eq!(measure()?, refused());
    fs::write(&moon, "#!/bin/sh\nexit 47\n")?;
    fs::set_permissions(&moon, fs::Permissions::from_mode(0o700))?;
    assert_eq!(measure()?, refused());
    fs::write(&moon, r#"#!/bin/sh
set -eu
[ "$1" = ci ] && [ "$2" = --base ] && [ "$4" = --head ] && [ "$5" = HEAD ]
[ "$(git rev-parse HEAD^)" = "$3" ]
git show HEAD:src/lib.rs | grep -q 'a + b'
git show "$3:src/lib.rs" | grep -q 'a - b'
"#)?;
    assert_eq!(measure()?, VerificationAnswer::Issued);
    Ok(())
}

#[test]
fn compilation_failure_stops_before_private_tests_and_hides_compiler_output() -> TestResult {
    let lab = Lab::new()?;
    lab.hide_tests(&[("private-clause", ADDS_NEGATIVE)])?;
    let source = fixed().replace("a + b", "\"private-compiler-marker\"");
    let answer = judge(&lab, |checkout| {
        Ok(fs::write(checkout.join("src/lib.rs"), source)?)
    })?;
    assert_eq!(answer, VerificationAnswer::Rejected {
        code: RejectionCode::VerificationFailed,
        detail: "compilation check failed".into(),
    });
    assert_eq!(lab.receipts()?, 0);
    Ok(())
}

#[test]
fn verifier_replays_private_counterexamples_for_each_candidate() -> TestResult {
    let lab = Lab::new()?;
    let replay = lab.file("replay.rs");
    fs::write(&replay, ADDS_NEGATIVE)?;
    fs::set_permissions(&replay, fs::Permissions::from_mode(0o600))?;
    let mut package = Lab::package();
    package["replay"] = json!([{ "clause": "negative-case", "file": replay }]);
    lab.write_package_policy(&package)?;
    let source = fixed().replace("a + b", "if a < 0 { 0 } else { a + b }");
    let answer = judge(&lab, |checkout| {
        Ok(fs::write(checkout.join("src/lib.rs"), source)?)
    })?;
    assert_eq!(answer, VerificationAnswer::Rejected {
        code: RejectionCode::HoldoutFailed,
        detail: "negative-case".into(),
    });
    let answer = judge(&lab, |checkout| {
        Ok(fs::write(checkout.join("src/lib.rs"), fixed())?)
    })?;
    assert_eq!(answer, VerificationAnswer::Issued);
    Ok(())
}

#[test]
fn a_candidate_that_only_fits_the_visible_tests_learns_only_the_clause() -> TestResult {
    let lab = Lab::new()?;
    lab.hide_tests(&[("REQ-large", ADDS_LARGE), ("REQ-negative", ADDS_NEGATIVE)])?;
    // Right for the visible tests and for large numbers, wrong for negative ones.
    let source = fixed().replace("a + b", "if a < 0 { 0 } else { a + b }");
    let answer = judge(&lab, |checkout| {
        Ok(fs::write(checkout.join("src/lib.rs"), source)?)
    })?;
    assert_eq!(
        answer,
        VerificationAnswer::Rejected {
            code: RejectionCode::HoldoutFailed,
            detail: "REQ-negative".into(),
        }
    );
    Ok(())
}

#[test]
fn a_candidate_that_meets_the_hidden_clauses_gets_its_receipt() -> TestResult {
    let lab = Lab::new()?;
    lab.hide_tests(&[("REQ-large", ADDS_LARGE), ("REQ-negative", ADDS_NEGATIVE)])?;
    let answer = judge(&lab, |checkout| {
        Ok(fs::write(checkout.join("src/lib.rs"), fixed())?)
    })?;
    assert_eq!(answer, VerificationAnswer::Issued);
    Ok(())
}

#[test]
fn a_candidate_without_a_locked_contract_cannot_get_a_receipt_when_lint_fails() -> TestResult {
    let lab = Lab::new()?;
    let source = fixed().replace("a + b", "let sum = a + b;\n    sum");
    let answer = judge(&lab, |checkout| {
        Ok(fs::write(checkout.join("src/lib.rs"), source)?)
    })?;
    assert_eq!(answer, VerificationAnswer::Rejected {
        code: RejectionCode::VerificationFailed,
        detail: "lint check failed".into(),
    });
    assert_eq!(lab.receipts()?, 0);
    Ok(())
}

#[test]
fn leaving_a_hidden_test_early_does_not_count_as_passing_it() -> TestResult {
    let lab = Lab::new()?;
    lab.hide_tests(&[("REQ-large", ADDS_LARGE)])?;
    let source = fixed().replace(
        "a + b",
        "if a > 100 {\n        std::process::exit(0)\n    }\n    a + b",
    );
    let answer = judge(&lab, |checkout| {
        Ok(fs::write(checkout.join("src/lib.rs"), source)?)
    })?;
    assert_eq!(
        answer,
        VerificationAnswer::Rejected {
            code: RejectionCode::HoldoutFailed,
            detail: "REQ-large".into(),
        }
    );
    Ok(())
}

#[test]
fn hidden_tests_that_never_run_block_the_receipt() -> TestResult {
    let lab = Lab::new()?;
    lab.hide_tests(&[("REQ-empty", "// No test yet.\n")])?;
    let answer = judge(&lab, |checkout| {
        Ok(fs::write(checkout.join("src/lib.rs"), fixed())?)
    })?;
    assert!(
        matches!(
            answer,
            VerificationAnswer::Rejected {
                code: RejectionCode::VerificationFailed,
                ..
            }
        ),
        "{answer:?}"
    );
    Ok(())
}

#[test]
fn unusable_hidden_tests_stop_the_verifier_at_start() -> TestResult {
    let lab = Lab::new()?;
    lab.hide_tests(&[("REQ-large", ADDS_LARGE)])?;
    let shared = lab.file("artifacts/hidden.rs");
    fs::write(&shared, ADDS_LARGE)?;
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o600))?;
    let hidden = lab.file("holdouts/REQ-large.rs");
    let public = lab.file("holdouts/public.rs");
    fs::write(&public, ADDS_LARGE)?;
    fs::set_permissions(&public, fs::Permissions::from_mode(0o644))?;
    for holdouts in [
        json!([{"clause": "REQ-gone", "file": lab.file("holdouts/gone.rs")}]),
        json!([{"clause": "REQ-shared", "file": shared}]),
        json!([{"clause": "REQ-public", "file": lab.file("holdouts/public.rs")}]),
        json!([{"clause": "REQ-relative", "file": "holdouts/REQ-large.rs"}]),
        json!([{"clause": "two words", "file": hidden}]),
        json!([{"clause": "REQ-1", "file": hidden}, {"clause": "REQ-1", "file": hidden}]),
    ] {
        let mut package = Lab::package();
        package["holdouts"] = holdouts.clone();
        lab.write_package_policy(&package)?;
        let output = lab.serve_command().stderr(Stdio::piped()).output()?;
        assert!(!output.status.success(), "{holdouts}");
        let reason = String::from_utf8(output.stderr)?;
        assert!(reason.contains("holdout"), "{holdouts}: {reason}");
    }
    Ok(())
}

#[test]
fn directories_that_tests_lock_are_removed_after_the_job() -> TestResult {
    let lab = Lab::with(PLAIN_RUNNER, &[], |seed| {
        let source = SOURCE.replace("fn guard() {", "fn guard() -> std::io::Result<()> {").replace(
            "        assert_eq!(super::add(2, 0), 2);",
            concat!(
                "        use std::os::unix::fs::PermissionsExt;\n",
                "        let locked = std::env::temp_dir().join(\"locked\");\n",
                "        std::fs::create_dir(&locked)?;\n",
                "        std::fs::write(locked.join(\"file\"), \"\")?;\n",
                "        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555))?;\n",
                "        Ok(())",
            ),
        );
        fs::write(seed.join("src/lib.rs"), source)?;
        Ok(())
    })?;
    let request = lab.candidate_with(|checkout| {
        let file = checkout.join("src/lib.rs");
        let source = fs::read_to_string(&file)?.replace("a - b", "a + b");
        fs::write(file, source)?;
        Ok(())
    })?;
    let _serve = lab.serve()?;
    lab.submit(&request)?;
    assert_eq!(lab.answer(&request)?, VerificationAnswer::Issued);
    assert_eq!(fs::read_dir(lab.file("scratch"))?.count(), 0);
    Ok(())
}

/// Root can delete anything, so as root the verifier runs under another ID.
#[test]
fn old_scratch_never_stops_an_unprivileged_verifier() -> TestResult {
    let lab = Lab::new()?;
    let locked = lab.file("scratch/verify-old/locked");
    fs::create_dir_all(&locked)?;
    fs::write(locked.join("file"), "")?;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555))?;
    let mut serve = lab.serve_command();
    serve
        .env("SCARLETT_CARGO", "/usr/bin/true")
        .env("SCARLETT_RUSTC", "/usr/bin/true");
    let root = rustix::process::geteuid().is_root();
    let foreign = lab.file("scratch/verify-foreign/locked");
    if root {
        let binary = lab.file("verifier");
        fs::copy(env!("CARGO_BIN_EXE_dev"), &binary)?;
        let owned = Command::new("chown")
            .args(["-R", "65534:65534"])
            .arg(&lab.dir)
            .status()?;
        assert!(owned.success());
        // Belongs to somebody else: nothing the verifier does can remove it.
        fs::create_dir_all(&foreign)?;
        fs::write(foreign.join("file"), "")?;
        let environment: Vec<_> = serve
            .get_envs()
            .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
            .collect();
        serve = Command::new("/usr/bin/setpriv");
        serve
            .args(["--reuid=65534", "--regid=65534", "--clear-groups"])
            .arg(&binary)
            .args(["verify", "serve"])
            .env_clear()
            .envs(environment);
    }
    let _serve = Serve(serve.spawn()?);
    let id = Uuid::new_v4().simple().to_string();
    let pending = lab.file("requests/x");
    fs::write(&pending, b"{}")?;
    fs::set_permissions(&pending, fs::Permissions::from_mode(0o644))?;
    fs::rename(
        &pending,
        lab.file("requests").join(format!("{id}.request.json")),
    )?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while read_answer(&lab.file("requests"), &id)?.is_none() {
        assert!(Instant::now() < deadline, "the verifier is not serving");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!lab.file("scratch/verify-old").exists());
    assert_eq!(foreign.exists(), root);
    Ok(())
}

#[test]
fn junk_and_excess_requests_cannot_starve_the_oldest_one() -> TestResult {
    let lab = Lab::new()?;
    let requests = lab.file("requests");
    for index in 0..5000 {
        fs::write(requests.join(format!("junk-{index}")), b"")?;
    }
    let request = lab.candidate(&fixed())?;
    lab.submit(&request)?;
    let flood: Vec<_> = (0..80)
        .map(|_| Uuid::new_v4().simple().to_string())
        .collect();
    for id in &flood {
        std::thread::sleep(Duration::from_millis(5));
        fs::write(requests.join(format!("{id}.request.json")), b"{}")?;
    }
    let _serve = lab.serve()?;
    assert_eq!(lab.answer(&request)?, VerificationAnswer::Issued);
    let mut refused = 0;
    for id in &flood {
        if let Some(VerificationAnswer::Rejected { detail, .. }) = read_answer(&requests, id)? {
            refused += usize::from(detail.contains("queue is full"));
        }
    }
    assert_eq!(refused, 17, "64 requests wait, the newest 17 are refused");
    Ok(())
}

/// Judges one candidate for a trusted branch with an unusual layout.
fn judge(lab: &Lab, change: impl FnOnce(&Path) -> TestResult) -> TestResult<VerificationAnswer> {
    let request = lab.candidate_with(change)?;
    let _serve = lab.serve()?;
    lab.submit(&request)?;
    let answer = lab.answer(&request)?;
    assert_eq!(lab.receipts()? == 2, answer == VerificationAnswer::Issued);
    Ok(answer)
}

fn assert_policy_refusal(answer: &VerificationAnswer, expected: &str) {
    assert!(
        matches!(answer, VerificationAnswer::Rejected { code: RejectionCode::ManifestPolicy, detail }
            if detail.contains(expected)),
        "{answer:?}"
    );
}

#[test]
fn a_build_dependency_behind_a_linked_directory_stays_closed() -> TestResult {
    let lab = Lab::with(PLAIN_RUNNER, &[], |seed| {
        fs::create_dir(seed.join("real"))?;
        fs::rename(seed.join("helper"), seed.join("real/helper"))?;
        Ok(symlink("real/helper", seed.join("helper"))?)
    })?;
    lab.write_policy(Some(&["src/**/*.rs", "real/**"]))?;
    let answer = judge(&lab, |checkout| {
        Ok(fs::write(
            checkout.join("real/helper/src/lib.rs"),
            forging_build_code(),
        )?)
    })?;
    assert_policy_refusal(&answer, "\"real/helper/src/lib.rs\"");
    Ok(())
}

#[test]
fn a_dangling_build_script_link_refuses_every_candidate() -> TestResult {
    let lab = Lab::with(PLAIN_RUNNER, &[], |seed| {
        fs::remove_file(seed.join("build.rs"))?;
        Ok(symlink("src/setup.rs", seed.join("build.rs"))?)
    })?;
    let answer = judge(&lab, |checkout| {
        let code = forging_build_code().replace("pub fn run()", "fn main()");
        Ok(fs::write(checkout.join("src/setup.rs"), code)?)
    })?;
    assert_policy_refusal(&answer, "trusted base could not be read");
    Ok(())
}

#[test]
fn a_hidden_submodule_change_is_refused() -> TestResult {
    let old = format!("160000,{},dep", "1".repeat(40));
    let lab = Lab::with(
        PLAIN_RUNNER,
        &["update-index", "--add", "--cacheinfo", &old],
        |seed| {
            Ok(fs::write(
                seed.join(".gitmodules"),
                "[submodule \"dep\"]\n\tpath = dep\n\turl = https://example.invalid/dep.git\n\tignore = all\n",
            )?)
        },
    )?;
    let answer = judge(&lab, |checkout| {
        fs::write(checkout.join("src/lib.rs"), fixed())?;
        let new = format!("160000,{},dep", "2".repeat(40));
        git(checkout, &["update-index", "--cacheinfo", &new])?;
        Ok(())
    })?;
    assert_policy_refusal(&answer, "\"dep\"");
    Ok(())
}

/// The unit keeps its scratch below the home directory, where Cargo would find
/// the user's own configuration.
#[test]
fn cargo_configuration_above_the_scratch_directory_is_not_read() -> TestResult {
    let lab = Lab::new()?;
    fs::create_dir(lab.file(".cargo"))?;
    fs::write(lab.file(".cargo/config.toml"), "[build]\ntarget-dir = 5\n")?;
    let answer = judge(&lab, |checkout| {
        Ok(fs::write(checkout.join("src/lib.rs"), fixed())?)
    })?;
    assert_eq!(answer, VerificationAnswer::Issued);
    Ok(())
}
