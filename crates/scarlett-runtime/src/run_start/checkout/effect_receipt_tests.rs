use super::*;
use crate::flow::owner::{self, Owner, StandardPolicy};
use crate::flow::steps::Worker;
use crate::flow::steps::publish::{Authorization, Publish};
use crate::flow::store::effect_receipt::{self, Claimed, Effect};
use crate::flow::store::types::StepKey;
use crate::flow::store::{expiry, retention, steps};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const PROJECT: &str = "effect-receipts";
const BRANCH: &str = "scarlett/receipt";
const TARGET: &str = "refs/heads/scarlett/receipt";
const TOOLCHAIN: &str = "fixture-toolchain";
const MACHINE: &str = "fixture-machine";
const PUBLISHER: &str = "publisher";
const CHILD: &str = "effect-receipt-child";
const MODE: &str = "EFFECT_RECEIPT_MODE";
const ROOT: &str = "EFFECT_RECEIPT_ROOT";
const DATABASE: &str = "EFFECT_RECEIPT_DATABASE";
const RUN: &str = "EFFECT_RECEIPT_RUN";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kill {
    BeforeCommit,
    AfterCommit,
    AfterReceipt,
    AfterInbox,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Restart,
    Sweep,
}

struct Remote {
    addr: SocketAddr,
    root: PathBuf,
    kill: Kill,
    held: AtomicBool,
    dropped: AtomicBool,
    release: AtomicBool,
    offline: AtomicBool,
    stop: AtomicBool,
    pushes: AtomicUsize,
}

impl Remote {
    fn serve(root: &Path, kill: Kill) -> TestResult<Arc<Self>> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let remote = Arc::new(Self {
            addr: listener.local_addr()?,
            root: root.to_owned(),
            kill,
            held: AtomicBool::new(false),
            dropped: AtomicBool::new(false),
            release: AtomicBool::new(false),
            offline: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            pushes: AtomicUsize::new(0),
        });
        let shared = Arc::clone(&remote);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if shared.stop.load(Ordering::SeqCst) {
                    return;
                }
                if let Ok(stream) = stream {
                    let remote = Arc::clone(&shared);
                    std::thread::spawn(move || remote.answer(stream).is_ok());
                }
            }
        });
        Ok(remote)
    }

    fn url(&self) -> String {
        format!("http://{}/remote.git", self.addr)
    }

    fn hold(&self) {
        self.held.store(true, Ordering::SeqCst);
        while !self.release.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn answer(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let invalid = || std::io::Error::other("invalid fixture request");
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let mut words = line.split_whitespace();
        let method = words.next().ok_or_else(invalid)?.to_owned();
        let uri = words.next().ok_or_else(invalid)?.to_owned();
        let (path, query) = uri.split_once('?').unwrap_or((&uri, ""));
        let (mut length, mut content, mut protocol) = (0, String::new(), String::new());
        loop {
            let mut header = String::new();
            reader.read_line(&mut header)?;
            let Some((name, value)) = header.trim().split_once(": ") else {
                break;
            };
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.parse().map_err(|_| invalid())?,
                "content-type" => content = value.to_owned(),
                "git-protocol" => protocol = value.to_owned(),
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        if self.offline.load(Ordering::SeqCst) {
            return Ok(());
        }
        let push = method == "POST" && path.ends_with("/git-receive-pack");
        if push
            && self.kill == Kill::BeforeCommit
            && !self.dropped.swap(true, Ordering::SeqCst)
        {
            self.hold();
            return Ok(());
        }
        let mut child = Command::new("/usr/bin/git")
            .arg("http-backend")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_PROJECT_ROOT", &self.root)
            .env("GIT_HTTP_EXPORT_ALL", "1")
            .env("PATH_INFO", path)
            .env("QUERY_STRING", query)
            .env("REQUEST_METHOD", &method)
            .env("CONTENT_TYPE", &content)
            .env("CONTENT_LENGTH", length.to_string())
            .env("HTTP_GIT_PROTOCOL", &protocol)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        child.stdin.take().ok_or_else(invalid)?.write_all(&body)?;
        let output = child.wait_with_output()?.stdout;
        if push {
            self.pushes.fetch_add(1, Ordering::SeqCst);
            if self.kill == Kill::AfterCommit {
                self.hold();
                return Ok(());
            }
        }
        let status = output
            .strip_prefix(b"Status: ")
            .and_then(|rest| rest.split(|byte| *byte == b'\r').next())
            .unwrap_or(b"200 OK");
        stream.write_all(b"HTTP/1.1 ")?;
        stream.write_all(status)?;
        stream.write_all(b"\r\nConnection: close\r\n")?;
        stream.write_all(&output)
    }
}

struct Fixture {
    root: TempDir,
    remote: Arc<Remote>,
    database: String,
    pool: PgPool,
    run: Uuid,
    verifier_enrollment: Uuid,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.remote.release.store(true, Ordering::SeqCst);
        self.remote.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.remote.addr);
    }
}

fn options(database: &str) -> TestResult<PgConnectOptions> {
    let options: PgConnectOptions = std::env::var("SCARLETT_PG_WORKFLOW_TEST_URL")?.parse()?;
    assert_eq!(std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB")?, "yes");
    assert!(!matches!(options.get_port(), 5432 | 54341));
    Ok(options.database(database))
}

fn policy() -> StandardPolicy {
    StandardPolicy {
        approve_publish: true,
        ..StandardPolicy::default()
    }
}

impl Fixture {
    async fn new(kill: Kill) -> TestResult<Self> {
        let root = tempfile::tempdir()?;
        for name in ["seed", "workspaces", "receipts"] {
            fs::create_dir(root.path().join(name))?;
        }
        let seed = root.path().join("seed");
        let bare = root.path().join("remote.git");
        let bare = bare.to_str().ok_or("remote path")?;
        let git = Git::new(root.path(), &seed)?;
        git.local(&["init", "-q", "--initial-branch=main"])?;
        git.local(&["config", "user.name", "Fixture"])?;
        git.local(&["config", "user.email", "fixture@example.invalid"])?;
        fs::write(seed.join("value.txt"), b"original\n")?;
        git.local(&["add", "--all"])?;
        git.local(&["commit", "-qm", "initial"])?;
        let base = git.local(&["rev-parse", "HEAD"])?;
        git.local(&["clone", "-q", "--bare", "--no-local", ".", bare])?;
        git.local(&["--git-dir", bare, "config", "http.receivepack", "true"])?;
        let remote = Remote::serve(root.path(), kill)?;
        let mappings = json!([{
            "org_id": "org", "factory_project_id": "project", "project_repository_id": "repo",
            "mirror_path": bare, "remote_url": remote.url(), "publish_branch": BRANCH,
            "token_env": null, "revision": base,
        }]);
        fs::write(root.path().join("map.json"), mappings.to_string())?;
        fs::write(
            root.path().join("trusted.pub"),
            signer()?.public_key().as_ref(),
        )?;

        let admin = PgPool::connect_with(options("postgres")?).await?;
        let database = format!("effect_receipt_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {database}"))
            .execute(&admin)
            .await?;
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect_with(options(&database)?)
            .await?;
        sqlx::raw_sql(publication::race_schema::DDL)
            .execute(&pool)
            .await?;
        sqlx::raw_sql(include_str!(
            "../../../../../migrations/verification-rejections.sql"
        ))
        .execute(&pool)
        .await?;
        sqlx::raw_sql(concat!(
            include_str!("../../../tests/pg/support/receipt_scope.sql"),
            include_str!("../../../../../migrations/0534-clause-contracts.sql"),
            include_str!("../../../../../migrations/0539-contract-submissions.sql"),
        ))
        .execute(&pool)
        .await?;
        owner::install(&pool).await?;
        let verifier_enrollment = crate::pg::worker_keys::register_worker_key(
            &pool, "project", "verifier-worker", signer()?.public_key().as_ref(), 1,
        ).await?;
        let run = owner::start_yaml(
            &pool,
            PROJECT,
            "publish-once",
            &format!("nodes: {{publish: {{step: publish, config: {{branch: {BRANCH}}}}}}}"),
            json!({}),
        )
        .await?;
        sqlx::query(
            "INSERT INTO factory_pending_starts
             (id, org_id, factory_project_id, binding_id, kickoff_key, status, attempts,
              claim_generation, lease_owner, lease_expires_at, available_at, work_item_generation,
              created_at, updated_at)
             VALUES ($1,'org','project',$1::text,'publish','leased',1,2,'candidate-worker',
                     now()+interval '1 hour',now(),1,now(),now())",
        )
        .bind(run)
        .execute(&pool)
        .await?;
        let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await?;
        let mut first = Owner::new(pool.clone(), "first".into(), MACHINE.into(), policy());
        assert!(first.claim(shard).await?);
        first.tick().await?;
        drop(first);
        sqlx::query("UPDATE flow.shard SET lease_until=clock_timestamp() WHERE shard=$1")
            .bind(shard)
            .execute(&pool)
            .await?;
        Ok(Self {
            root,
            remote,
            database,
            pool,
            run,
            verifier_enrollment,
        })
    }

    fn spawn(&self, mode: &str) -> TestResult<std::process::Child> {
        let path = module_path!();
        let module = path.split_once("::").ok_or("module path")?.1;
        let log = fs::File::create(self.root.path().join(format!("{mode}.log")))?;
        Ok(Command::new(std::env::current_exe()?)
            .args(["--exact", "--include-ignored", "--nocapture"])
            .arg(format!("{module}::process"))
            .env(MODE, mode)
            .env(ROOT, self.root.path())
            .env(DATABASE, &self.database)
            .env(RUN, self.run.to_string())
            .env(MAP_ENV, self.root.path().join("map.json"))
            .env(
                "SCARLETT_VERIFIER_PUBLIC_KEY",
                self.root.path().join("trusted.pub"),
            )
            .env("SCARLETT_VERIFIED_TOOLCHAIN", TOOLCHAIN)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()?)
    }

    fn log(&self, mode: &str) -> String {
        fs::read_to_string(self.root.path().join(format!("{mode}.log"))).unwrap_or_default()
    }

    async fn truth(&self, sql: &str) -> TestResult<bool> {
        Ok(sqlx::query_scalar(sql)
            .bind(self.run)
            .fetch_one(&self.pool)
            .await?)
    }

    async fn until(&self, child: &mut std::process::Child, sql: Option<&str>) -> TestResult {
        for _ in 0..1200 {
            let ready = match sql {
                Some(sql) => self.truth(sql).await?,
                None => self.remote.held.load(Ordering::SeqCst),
            };
            if ready {
                return Ok(());
            }
            if let Some(status) = child.try_wait()? {
                return Err(format!("child left with {status}: {}", self.log("publish")).into());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        child.kill()?;
        Err(format!("child never got there: {}", self.log("publish")).into())
    }

    async fn publish_and_kill(&self) -> TestResult {
        let held = if self.remote.kill == Kill::AfterReceipt {
            let mut tx = self.pool.begin().await?;
            sqlx::query("LOCK TABLE flow.inbox IN SHARE MODE")
                .execute(&mut *tx)
                .await?;
            Some(tx)
        } else {
            None
        };
        let mut child = self.spawn("publish")?;
        let reached = match self.remote.kill {
            Kill::BeforeCommit | Kill::AfterCommit => None,
            Kill::AfterReceipt => Some(
                "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE relation='flow.inbox'::regclass
                   AND NOT granted) AND $1::uuid IS NOT NULL",
            ),
            Kill::AfterInbox => Some(
                "SELECT EXISTS (SELECT 1 FROM flow.inbox WHERE run_id=$1
                   AND dedupe_key LIKE 'step:%')",
            ),
        };
        self.until(&mut child, reached).await?;
        child.kill()?;
        child.wait()?;
        loop {
            let left: i64 = sqlx::query_scalar(
                "SELECT count(pg_terminate_backend(pid)) FROM pg_stat_activity
                 WHERE datname=current_database() AND application_name=$1",
            )
            .bind(CHILD)
            .fetch_one(&self.pool)
            .await?;
            if left == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if let Some(tx) = held {
            tx.rollback().await?;
        }
        self.remote.release.store(true, Ordering::SeqCst);
        self.lapse().await
    }

    async fn lapse(&self) -> TestResult {
        sqlx::query(
            "UPDATE flow.step SET claim_until=clock_timestamp()-interval '1 second'
             WHERE run_id=$1 AND state='running'",
        )
        .bind(self.run)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn child(&self, mode: &str) -> TestResult<String> {
        let mut child = self.spawn(mode)?;
        for _ in 0..1200 {
            if let Some(status) = child.try_wait()? {
                let log = self.log(mode);
                assert!(status.success(), "{log}");
                return Ok(fs::read_to_string(self.root.path().join("verdict")).unwrap_or_default());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        child.kill()?;
        Err(format!("{mode} did not finish: {}", self.log(mode)).into())
    }

    async fn report(&self) -> TestResult<Value> {
        Ok(owner::inspect(&self.pool, PROJECT, self.run).await?)
    }

    fn published(&self) -> TestResult<Option<String>> {
        let bare = self.root.path().join("remote.git");
        let git = Git::new(self.root.path(), &bare)?;
        let found = git.local(&["for-each-ref", "--format=%(objectname)", TARGET])?;
        Ok((!found.is_empty()).then_some(found))
    }
}

fn signer() -> TestResult<Ed25519KeyPair> {
    Ed25519KeyPair::from_seed_unchecked(&[7; 32]).map_err(|_| "invalid fixture key".into())
}

fn candidate(root: &Path, pool: &PgPool, run: Uuid) -> TestResult<Checkout> {
    let mapping = load_mapping(root.join("map.json"), "org", "project", Some("repo"))?;
    let base = mapping.revision.clone();
    let lease = PublicationLease {
        task_id: run.to_string(),
        generation: 2,
        worker_id: "candidate-worker".into(),
        worker_principal: "candidate-worker".into(),
        pool: pool.clone(),
    };
    let store = ArtifactStore::open(&root.join("artifacts"))?;
    let mut checkout =
        provision_workspace(mapping, root.join("workspaces"), Some(store), Some(lease))?;
    let cwd = checkout.roots.worktree.clone();
    let git = Git::new(root, &cwd)?;
    fs::write(cwd.join("value.txt"), b"updated\n")?;
    git.local(&["add", "--all"])?;
    let tree = git.local(&["write-tree"])?;
    let patch = git.local(&["diff", "--cached", "--binary", "--no-renames", "HEAD"])?;
    let artifact = checkout
        .artifact_store
        .as_ref()
        .ok_or("store")?
        .put_scoped(&checkout.artifact_access, patch.as_bytes())?;
    let receipt = serde_json::to_vec(&json!({
        "task_id": run.to_string(), "worker_id": "candidate-worker",
        "author_id": "candidate-worker", "reviewer_id": format!("ed25519:{}", blake3::hash(signer()?.public_key().as_ref()).to_hex()), "generation": 2,
        "tree": tree, "base": base, "branch": BRANCH, "approved": true, "formatted": true,
        "repository": checkout.remote_url(), "package": "fixture", "policy": "scarlett-cargo-v1",
        "toolchain": TOOLCHAIN, "artifact_id": artifact, "passed": 1, "failed": 0, "ignored": 0,
        "expires": SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() + 600,
    }))?;
    let receipts = root.join("receipts");
    let signature = signer()?.sign(&receipt);
    fs::write(receipts.join(format!("{tree}.json")), receipt)?;
    fs::write(receipts.join(format!("{tree}.sig")), signature.as_ref())?;
    checkout.applied_tree = Some(tree);
    checkout.applied_artifact = Some(artifact);
    checkout.receipt_root = Some(receipts);
    Ok(checkout)
}

async fn publish(root: &Path, pool: PgPool, run: Uuid, scheduled: bool) -> TestResult {
    let (execution, firing, attempt) =
        sqlx::query_as("SELECT execution, firing, attempt FROM flow.step WHERE run_id=$1")
            .bind(run)
            .fetch_one(&pool)
            .await?;
    let checkout = candidate(root, &pool, run)?;
    let authorization = Authorization {
        key: StepKey {
            run_id: run,
            execution,
            firing,
            attempt,
        },
        project: PROJECT.into(),
        repository: checkout.remote_url().ok_or("remote")?.to_owned(),
        branch: BRANCH.into(),
        tree: checkout.applied_tree().ok_or("tree")?.to_owned(),
        package: "fixture".into(),
        passed: 1,
        message: "Apply verified changes".into(),
    };
    let publish = Publish::new(pool.clone(), PUBLISHER.into(), checkout, authorization)?;
    let worker = Worker {
        pool,
        machine: MACHINE.into(),
        owner: PUBLISHER.into(),
        model: None,
        judge: None,
        publish: Some(publish),
        remote: None,
    };
    if scheduled {
        return Ok(worker.run(std::num::NonZeroU8::MIN).await?);
    }
    let done = worker.tick("publish").await?;
    std::future::pending::<()>().await;
    Err(format!("publish step returned {done}").into())
}

async fn broken_diff(root: &Path, pool: PgPool, run: Uuid) -> TestResult {
    let mut checkout = candidate(root, &pool, run)?;
    checkout.observed_parent = "1".repeat(40);
    let tree = checkout.applied_tree().ok_or("tree")?;
    let repository = checkout.remote_url().ok_or("remote")?;
    let result = checkout.publish(
        tree, BRANCH, "fixture", 1, "Apply verified changes", repository, None,
        || async { true }, |_| async { panic!("an unreadable diff must not seal a push") },
    ).await;
    assert!(matches!(result, Err(PublishError::PushFailed)), "{result:?}");
    Ok(())
}

async fn serve(pool: PgPool, run: Uuid) -> TestResult {
    let mut service = Owner::new(pool.clone(), "second".into(), MACHINE.into(), policy());
    let shutdown = CancellationToken::new();
    let finished = async {
        loop {
            let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id=$1")
                .bind(run)
                .fetch_one(&pool)
                .await?;
            if status != "running" {
                shutdown.cancel();
                return Ok::<_, sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let (served, finished) = tokio::join!(service.run(shutdown.clone()), finished);
    served?;
    Ok(finished?)
}

#[tokio::test]
#[ignore = "started by the kill tests"]
async fn process() -> TestResult {
    let Ok(mode) = std::env::var(MODE) else {
        return Ok(());
    };
    let root = PathBuf::from(std::env::var(ROOT)?);
    let run: Uuid = std::env::var(RUN)?.parse()?;
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect_with(options(&std::env::var(DATABASE)?)?.application_name(CHILD))
        .await?;
    match mode.as_str() {
        "publish" => publish(&root, pool, run, false).await,
        "publish-scheduled" => publish(&root, pool, run, true).await,
        "broken-diff" => broken_diff(&root, pool, run).await,
        "restart" => {
            let verdict = owner::restart(&pool, PROJECT, run).await?;
            Ok(fs::write(root.join("verdict"), format!("{verdict:?}"))?)
        }
        _ => serve(pool, run).await,
    }
}

async fn killed(kill: Kill, route: Route) -> TestResult<(Fixture, String)> {
    let fixture = Fixture::new(kill).await?;
    fixture.publish_and_kill().await?;
    let verdict = match route {
        Route::Restart => fixture.child("restart").await?,
        Route::Sweep => String::new(),
    };
    fixture.child("serve").await?;
    let (claims, messages): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT sum(claim_no)::bigint FROM flow.step WHERE run_id=$1),
                (SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND dedupe_key LIKE 'step:%')",
    )
    .bind(fixture.run)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!((claims, messages), (1, 1), "{kill:?} {route:?}");
    Ok((fixture, verdict))
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn unreadable_candidate_diff_never_seals_or_pushes() -> TestResult {
    let fixture = Fixture::new(Kill::AfterInbox).await?;
    fixture.child("broken-diff").await?;
    assert!(fixture.published()?.is_none());
    assert_eq!(fixture.remote.pushes.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn required_publish_keeps_the_run_open_until_delivery_is_confirmed() -> TestResult {
    let fixture = Fixture::new(Kill::AfterCommit).await?;
    let mut child = fixture.spawn("publish-scheduled")?;
    let observed = async {
        fixture.until(&mut child, None).await?;
        assert!(fixture.published()?.is_some());
        assert_eq!(fixture.report().await?["status"], "running");
        assert!(!fixture.truth("SELECT EXISTS (SELECT 1 FROM flow.inbox
            WHERE run_id=$1 AND dedupe_key LIKE 'step:%')").await?);
        Ok::<_, Box<dyn Error>>(())
    }.await;
    fixture.remote.release.store(true, Ordering::SeqCst);
    if child.try_wait()?.is_none() {
        child.kill()?;
    }
    child.wait()?;
    observed?;
    fixture.lapse().await?;
    fixture.child("serve").await?;
    assert_eq!(fixture.report().await?["status"], "success");
    Ok(())
}

async fn published_once(kill: Kill) -> TestResult {
    for route in [Route::Restart, Route::Sweep] {
        let (fixture, verdict) = killed(kill, route).await?;
        let report = fixture.report().await?;
        assert_eq!(report["status"], "success", "{kill:?} {route:?} {report}");
        let commit = fixture.published()?.ok_or("nothing was published")?;
        assert_eq!(report["outcomes"][0]["output"]["commit"], json!(commit));
        assert_eq!(fixture.remote.pushes.load(Ordering::SeqCst), 1);
        if route == Route::Restart {
            let expected = if kill == Kill::AfterInbox {
                "Idle"
            } else {
                "Recovered"
            };
            assert!(verdict.starts_with(expected), "{verdict}");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn killed_before_the_external_commit_finishes_the_sealed_push() -> TestResult {
    for route in [Route::Restart, Route::Sweep] {
        let (fixture, verdict) = killed(Kill::BeforeCommit, route).await?;
        let report = fixture.report().await?;
        assert_eq!(report["status"], "success", "{report}");
        let commit = fixture.published()?.ok_or("nothing was published")?;
        assert_eq!(report["outcomes"][0]["output"]["commit"], json!(commit));
        assert_eq!(fixture.remote.pushes.load(Ordering::SeqCst), 1);
        if route == Route::Restart {
            assert!(verdict.starts_with("Recovered"), "{verdict}");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn killed_after_the_external_commit_is_proved_by_the_remote() -> TestResult {
    published_once(Kill::AfterCommit).await
}

#[path = "effect_twin_tests.rs"]
mod effect_twin_tests;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn killed_after_the_receipt_returns_the_recorded_outcome() -> TestResult {
    published_once(Kill::AfterReceipt).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn killed_after_the_inbox_write_finishes_the_run() -> TestResult {
    published_once(Kill::AfterInbox).await
}

impl Fixture {
    async fn claim(&self, owner: &str) -> TestResult<StepKey> {
        let claim = steps::claim(&self.pool, "publish", MACHINE, owner, 30_000)
            .await?
            .ok_or("publish not queued")?;
        assert_eq!(claim.key.run_id, self.run);
        Ok(claim.key)
    }

    fn effect(&self, revision: &str) -> SealedPublication {
        SealedPublication {
            effect: Effect {
                org_id: "org".into(),
                project_id: "project".into(),
                repository_id: Some("repo".into()),
                remote: self.remote.url(),
                target: TARGET.into(),
                revision: revision.into(),
            },
            tree: "b".repeat(40),
            parent: "c".repeat(40),
            protected_effect_id: None,
            verifier_enrollment: self.verifier_enrollment,
            trial_verification: None,
            objects: vec![0; 8],
        }
    }

    async fn message(&self) -> TestResult<Value> {
        let body: Vec<u8> = sqlx::query_scalar(
            "SELECT body FROM flow.inbox WHERE run_id=$1 AND dedupe_key LIKE 'step:%'",
        )
        .bind(self.run)
        .fetch_one(&self.pool)
        .await?;
        Ok(serde_json::from_str(&crate::flow::store::codec::unpack(
            &body,
        )?)?)
    }
}

const fn claimed(key: StepKey, claim_no: i64, owner: &str) -> Claimed<'_> {
    Claimed {
        key,
        claim_no,
        owner,
    }
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn a_stale_owners_receipt_is_not_applied_to_a_newer_claim() -> TestResult {
    let fixture = Fixture::new(Kill::AfterInbox).await?;
    let pool = &fixture.pool;
    let key = fixture.claim("stale").await?;
    let stale = claimed(key, 1, "stale");
    let effect = fixture.effect(&"a".repeat(40));
    assert!(!effect_receipt::seal(pool, claimed(key, 1, "other"), &effect).await?);
    assert!(effect_receipt::seal(pool, stale, &effect).await?);
    assert!(!effect_receipt::seal(pool, stale, &effect).await?);
    assert!(!effect_receipt::record(pool, claimed(key, 1, "other"), "{}").await?);
    assert!(effect_receipt::record(pool, stale, r#"{"from":"stale"}"#).await?);
    sqlx::query("UPDATE flow.step SET claim_no=2, claimed_by='newer' WHERE run_id=$1")
        .bind(fixture.run)
        .execute(pool)
        .await?;
    assert!(!effect_receipt::record(pool, stale, r#"{"from":"late"}"#).await?);
    assert!(!effect_receipt::seal(pool, stale, &effect).await?);
    fixture.lapse().await?;
    assert_eq!(expiry::sweep(pool, 10).await?, 1);
    assert_eq!(fixture.message().await?["class"], "uncertain");
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn late_worker_cannot_reverse_an_uncertain_reconciliation() -> TestResult {
    let fixture = Fixture::new(Kill::AfterInbox).await?;
    let pool = &fixture.pool;
    let key = fixture.claim("worker").await?;
    let worker = claimed(key, 1, "worker");
    assert!(effect_receipt::seal(pool, worker, &fixture.effect(&"a".repeat(40))).await?);
    fixture.lapse().await?;
    sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() - interval '2 minutes' WHERE run_id=$1")
        .bind(fixture.run)
        .execute(pool)
        .await?;
    let version: i32 = sqlx::query_scalar("SELECT engine_version FROM flow.run WHERE run_id=$1")
        .bind(fixture.run)
        .fetch_one(pool)
        .await?;
    let open = effect_receipt::open(pool, Some(fixture.run), version, 10).await?;
    let receipt = open.first().ok_or("receipt not open")?;
    effect_receipt::conclude(pool, receipt, effect_receipt::Finding::Unreachable).await?;
    assert!(!effect_receipt::record(pool, worker, r#"{"from":"late"}"#).await?);
    assert_eq!(expiry::sweep(pool, 10).await?, 1);
    assert_eq!(fixture.message().await?["class"], "uncertain");
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn an_orphan_receipt_changes_nothing() -> TestResult {
    let fixture = Fixture::new(Kill::AfterInbox).await?;
    let pool = &fixture.pool;
    let key = fixture.claim("worker").await?;
    let worker = claimed(key, 1, "worker");
    let effect = fixture.effect(&"a".repeat(40));
    assert!(effect_receipt::seal(pool, worker, &effect).await?);
    let claim = crate::flow::store::types::StepClaim {
        key,
        claim_no: 1,
        owner: "worker".into(),
        body: String::new(),
        signal: None,
        repeat: crate::flow::steps::Repeat::Never,
    };
    let refused = crate::flow::steps::failure("target_occupied");
    let body = crate::flow::steps::results::finish(key, refused)?;
    assert!(steps::complete(pool, &claim, &body).await?);
    assert!(!effect_receipt::record(pool, worker, r#"{"from":"late"}"#).await?);
    assert_eq!(expiry::sweep(pool, 10).await?, 0);
    fixture.child("serve").await?;
    let report = fixture.report().await?;
    assert_eq!(report["status"], "failed", "{report}");
    assert_eq!(report["outcomes"][0]["class"], "target_occupied");
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn retention_removes_receipts_with_their_run() -> TestResult {
    let (fixture, _) = killed(Kill::AfterReceipt, Route::Sweep).await?;
    let receipt = "SELECT EXISTS (SELECT 1 FROM flow.effect_receipt WHERE run_id=$1)";
    assert!(fixture.truth(receipt).await?);
    assert_eq!(retention::purge(&fixture.pool, 0, 10).await?, 1);
    assert!(!fixture.truth(receipt).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn an_unreachable_remote_is_asked_again_before_the_step_is_uncertain() -> TestResult {
    for recovers in [true, false] {
        let fixture = Fixture::new(Kill::AfterCommit).await?;
        fixture.publish_and_kill().await?;
        fixture.remote.offline.store(true, Ordering::SeqCst);
        let verdict = fixture.child("restart").await?;
        assert!(verdict.starts_with("Uncertain"), "{verdict}");
        assert!(
            fixture
                .truth("SELECT state='running' FROM flow.step WHERE run_id=$1")
                .await?
        );
        if recovers {
            fixture.remote.offline.store(false, Ordering::SeqCst);
        } else {
            sqlx::query(
                "UPDATE flow.step SET claim_until=clock_timestamp()-interval '61 seconds'
                 WHERE run_id=$1",
            )
            .bind(fixture.run)
            .execute(&fixture.pool)
            .await?;
        }
        fixture.child("serve").await?;
        let report = fixture.report().await?;
        if recovers {
            assert_eq!(report["status"], "success", "{report}");
        } else {
            assert_eq!(report["outcomes"][0]["class"], "uncertain", "{report}");
        }
        assert_eq!(fixture.remote.pushes.load(Ordering::SeqCst), 1);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn a_moved_branch_does_not_prove_the_publish() -> TestResult {
    let fixture = Fixture::new(Kill::AfterCommit).await?;
    fixture.publish_and_kill().await?;
    let bare = fixture.root.path().join("remote.git");
    let git = Git::new(fixture.root.path(), &bare)?;
    git.local(&["update-ref", TARGET, "refs/heads/main"])?;
    fixture.child("serve").await?;
    let report = fixture.report().await?;
    assert_eq!(report["outcomes"][0]["class"], "target_occupied", "{report}");
    assert_eq!(fixture.remote.pushes.load(Ordering::SeqCst), 1);
    Ok(())
}

fn advance_remote(fixture: &Fixture, descendant: bool) -> TestResult {
    let published = fixture.published()?.ok_or("nothing was published")?;
    let bare = fixture.root.path().join("remote.git");
    let work = fixture.root.path().join("moved");
    let git = Git::new(fixture.root.path(), &work)?;
    git.local(&[
        "clone",
        "-q",
        bare.to_str().ok_or("remote path")?,
        work.to_str().ok_or("work path")?,
    ])?;
    let git = Git::new(fixture.root.path(), &work)?;
    git.local(&["config", "user.name", "Fixture"])?;
    git.local(&["config", "user.email", "fixture@example.invalid"])?;
    git.local(&["checkout", "-q", &published])?;
    if !descendant {
        git.local(&["reset", "--hard", "-q", "HEAD^"])?;
    }
    let content = if descendant { "descendant\n" } else { "divergent\n" };
    fs::write(work.join("moved.txt"), content)?;
    git.local(&["add", "--all"])?;
    git.local(&["commit", "-qm", "moved"])?;
    git.local(&["push", "-q", "--force", "origin", &format!("HEAD:{TARGET}")])?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn a_remote_descendant_proves_the_sealed_publish_without_another_push() -> TestResult {
    let fixture = Fixture::new(Kill::AfterCommit).await?;
    fixture.publish_and_kill().await?;
    let published = fixture.published()?.ok_or("nothing was published")?;
    advance_remote(&fixture, true)?;
    fixture.child("serve").await?;
    let report = fixture.report().await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["outcomes"][0]["output"]["commit"], json!(published));
    assert_eq!(fixture.remote.pushes.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn a_divergent_remote_finishes_as_an_occupied_target_without_another_push() -> TestResult {
    let fixture = Fixture::new(Kill::AfterCommit).await?;
    fixture.publish_and_kill().await?;
    let published = fixture.published()?.ok_or("nothing was published")?;
    advance_remote(&fixture, false)?;
    fixture.child("serve").await?;
    let report = fixture.report().await?;
    assert_eq!(report["status"], "failed", "{report}");
    assert_eq!(report["outcomes"][0]["class"], "target_occupied");
    assert_eq!(fixture.remote.pushes.load(Ordering::SeqCst), 1);
    assert_ne!(fixture.published()?, Some(published));
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn a_legacy_receipt_can_be_sealed_with_its_missing_provenance() -> TestResult {
    let fixture = Fixture::new(Kill::AfterInbox).await?;
    let key = fixture.claim("worker").await?;
    let worker = claimed(key, 1, "worker");
    let effect = fixture.effect(&"a".repeat(40));
    assert!(effect_receipt::seal(&fixture.pool, worker, &effect).await?);
    sqlx::query("UPDATE flow.effect_receipt SET parent=NULL, objects=NULL WHERE run_id=$1")
        .bind(fixture.run)
        .execute(&fixture.pool)
        .await?;
    assert!(effect_receipt::seal(&fixture.pool, worker, &effect).await?);
    assert!(!effect_receipt::seal(&fixture.pool, worker, &effect).await?);
    let stored: (String, Vec<u8>) = sqlx::query_as(
        "SELECT parent, objects FROM flow.effect_receipt WHERE run_id=$1",
    )
    .bind(fixture.run)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(stored.0, effect.parent);
    assert_eq!(stored.1, effect.objects);
    let mut moved = fixture.effect(&"a".repeat(40));
    moved.parent = "d".repeat(40);
    assert!(!effect_receipt::seal(&fixture.pool, worker, &moved).await?);
    assert!(!effect_receipt::seal(&fixture.pool, worker, &effect).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn a_lost_machine_keeps_the_published_outcome() -> TestResult {
    let fixture = Fixture::new(Kill::AfterReceipt).await?;
    sqlx::query("UPDATE flow.step SET machine=$2 WHERE run_id=$1")
        .bind(fixture.run)
        .bind(MACHINE)
        .execute(&fixture.pool)
        .await?;
    sqlx::query("INSERT INTO flow.machine VALUES ($1, now()-interval '1 hour')")
        .bind(MACHINE)
        .execute(&fixture.pool)
        .await?;
    let key = fixture.claim("worker").await?;
    let worker = claimed(key, 1, "worker");
    let effect = fixture.effect(&"a".repeat(40));
    assert!(effect_receipt::seal(&fixture.pool, worker, &effect).await?);
    assert_eq!(
        crate::flow::store::machines::sweep(&fixture.pool, 10).await?,
        0
    );
    assert!(effect_receipt::record(&fixture.pool, worker, r#"{"from":"worker"}"#).await?);
    assert_eq!(
        crate::flow::store::machines::sweep(&fixture.pool, 10).await?,
        1
    );
    assert_eq!(fixture.message().await?["from"], "worker");
    Ok(())
}
