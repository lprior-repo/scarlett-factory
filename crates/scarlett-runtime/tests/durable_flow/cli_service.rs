mod failure;

use std::{path::Path, process::Stdio, time::Duration};

use rustix::process::{Pid, Signal, kill_process};
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use serde_json::{Value, json};
use sqlx::{ConnectOptions, PgPool};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, Command},
    time::{sleep, timeout},
};
use uuid::Uuid;

type Test<T = ()> = Result<T, &'static str>;
const PROJECT: &str = "cli-service";
const DEADLINE: Duration = Duration::from_secs(15);

fn service(pool: &PgPool, root: &Path) -> Command {
    let url = pool.connect_options().to_url_lossy();
    let mut command = Command::new(env!("CARGO_BIN_EXE_scarlett-flow"));
    command
        .env_clear()
        .env("DATABASE_URL", url.as_str())
        .args([
            "service",
            "--owner",
            "new-owner",
            "--machine",
            "new-machine",
            "--root",
        ])
        .arg(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn service_rejects_uninstalled_database_without_readiness() -> Test {
    let db = super::blank_fixture()
        .await
        .map_err(|_| "create database failed")?;
    let root = tempfile::tempdir().map_err(|_| "create root failed")?;
    let output = timeout(DEADLINE, service(&db.pool, root.path()).output())
        .await
        .map_err(|_| "uninstalled service did not exit")?
        .map_err(|_| "run service failed")?;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    Ok(())
}

// Interrupt the first owner between local advertisement and execution. On takeover
// only a worker claim can finish the requeued noop, not inline owner execution.
async fn interrupted_noop(pool: &PgPool) -> Test<Uuid> {
    owner::install(pool).await.map_err(|_| "install failed")?;
    let run = owner::start_yaml(
        pool,
        PROJECT,
        "handoff",
        "nodes: {work: {step: noop}}\n",
        json!({}),
    )
    .await
    .map_err(|_| "start noop failed")?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
        .map_err(|_| "lookup shard failed")?;
    let first_pool = PgPool::connect(pool.connect_options().to_url_lossy().as_str())
        .await
        .map_err(|_| "connect first owner failed")?;
    let mut first = Owner::new(
        first_pool,
        "first".into(),
        "old-machine".into(),
        StandardPolicy::default(),
    );
    assert!(first.claim(shard).await.map_err(|_| "claim failed")?);
    first.tick().await.map_err(|_| "first tick failed")?;
    drop(first);
    let advertised: bool = sqlx::query_scalar(
        "SELECT state = 'running' AND claim_no = 0 AND local_lease IS NOT NULL
         FROM flow.step WHERE run_id = $1",
    )
    .bind(run)
    .fetch_one(pool)
    .await
    .map_err(|_| "lookup advertised step failed")?;
    assert!(advertised);
    super::expire(pool, shard)
        .await
        .map_err(|_| "expire failed")?;
    Ok(run)
}

async fn await_success(pool: &PgPool, run: Uuid, child: &mut Child) -> Test {
    for _ in 0..300 {
        if child
            .try_wait()
            .map_err(|_| "check service failed")?
            .is_some()
        {
            return Err("service exited before shutdown");
        }
        let report = owner::inspect(pool, PROJECT, run)
            .await
            .map_err(|_| "inspect failed")?;
        if report.get("status").and_then(Value::as_str) == Some("success") {
            assert_eq!(report.pointer("/outcomes/0/attempts"), Some(&json!(1)));
            let steps: Vec<(String, i64)> =
                sqlx::query_as("SELECT state, claim_no FROM flow.step WHERE run_id = $1")
                    .bind(run)
                    .fetch_all(pool)
                    .await
                    .map_err(|_| "lookup completed step failed")?;
            assert_eq!(steps, vec![("done".into(), 1)]);
            return Ok(());
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err("noop did not complete")
}

async fn lifecycle(pool: &PgPool, run: Uuid, child: &mut Child) -> Test {
    let stdout = child.stdout.take().ok_or("missing stdout")?;
    let mut lines = BufReader::new(stdout.take(4096)).lines();
    let ready = lines
        .next_line()
        .await
        .map_err(|_| "read readiness failed")?
        .ok_or("missing readiness")?;
    let ready: Value = serde_json::from_str(&ready).map_err(|_| "invalid readiness JSON")?;
    assert_eq!(ready.get("ready"), Some(&json!(true)));
    assert_eq!(ready.get("jobs"), Some(&json!(1)));
    assert_eq!(ready.get("version"), Some(&json!(owner::ENGINE_VERSION)));
    await_success(pool, run, child).await?;
    let raw =
        i32::try_from(child.id().ok_or("missing service PID")?).map_err(|_| "PID out of range")?;
    let pid = Pid::from_raw(raw).ok_or("invalid service PID")?;
    kill_process(pid, Signal::TERM).map_err(|_| "signal service failed")?;
    let stopped = lines
        .next_line()
        .await
        .map_err(|_| "read shutdown failed")?
        .ok_or("missing shutdown")?;
    let stopped: Value = serde_json::from_str(&stopped).map_err(|_| "invalid shutdown JSON")?;
    assert_eq!(stopped, json!({"stopped": true}));
    assert!(
        lines
            .next_line()
            .await
            .map_err(|_| "read EOF failed")?
            .is_none()
    );
    assert!(child.wait().await.map_err(|_| "wait failed")?.success());
    Ok(())
}

fn service_with_stderr(pool: &PgPool, root: &Path) -> Command {
    let mut command = service(pool, root);
    command.stderr(Stdio::piped());
    command
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn service_without_worker_health_announces_no_readiness() -> Test {
    // Readiness must come from actual worker health: break the worker's
    // first poll before the service starts, and it must exit nonzero with
    // no readiness line at all.
    let db = super::blank_fixture()
        .await
        .map_err(|_| "create database failed")?;
    owner::install(&db.pool)
        .await
        .map_err(|_| "install failed")?;
    sqlx::query("ALTER TABLE flow.step RENAME COLUMN local_lease TO unavailable_lease")
        .execute(&db.pool)
        .await
        .map_err(|_| "break worker polling failed")?;
    let root = tempfile::tempdir().map_err(|_| "create root failed")?;
    let output = timeout(DEADLINE, service(&db.pool, root.path()).output())
        .await
        .map_err(|_| "unhealthy service did not exit")?
        .map_err(|_| "run service failed")?;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "unhealthy worker must not announce readiness");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn service_exits_nonzero_when_worker_fails_after_readiness() -> Test {
    // Once healthy, a worker failure must fail the supervisor (nonzero
    // exit, no second stdout line), not drain gracefully into success.
    let db = super::blank_fixture()
        .await
        .map_err(|_| "create database failed")?;
    owner::install(&db.pool)
        .await
        .map_err(|_| "install failed")?;
    let root = tempfile::tempdir().map_err(|_| "create root failed")?;
    let mut child = service_with_stderr(&db.pool, root.path())
        .spawn()
        .map_err(|_| "spawn service failed")?;
    let result = timeout(DEADLINE, async {
        let stdout = child.stdout.take().ok_or("missing stdout")?;
        let stderr = child.stderr.take().ok_or("missing stderr")?;
        let mut lines = BufReader::new(stdout).lines();
        let ready = lines
            .next_line()
            .await
            .map_err(|_| "read readiness failed")?
            .ok_or("missing readiness")?;
        let ready: Value = serde_json::from_str(&ready).map_err(|_| "invalid readiness JSON")?;
        assert_eq!(ready.get("ready"), Some(&json!(true)));
        assert_eq!(ready.get("jobs"), Some(&json!(1)));
        assert_eq!(ready.get("version"), Some(&json!(owner::ENGINE_VERSION)));
        sqlx::query("ALTER TABLE flow.step RENAME COLUMN local_lease TO unavailable_lease")
            .execute(&db.pool)
            .await
            .map_err(|_| "break worker polling failed")?;
        let status = child.wait().await.map_err(|_| "wait failed")?;
        assert_eq!(status.code(), Some(1));
        assert!(!status.success());
        assert!(
            lines.next_line().await.map_err(|_| "read EOF failed")?.is_none(),
            "worker failure must not print a second stdout line"
        );
        let mut stderr_bytes = Vec::new();
        BufReader::new(stderr).read_to_end(&mut stderr_bytes).await.map_err(|_| "read stderr failed")?;
        assert!(
            stderr_bytes == b"service worker failed\n" || stderr_bytes == b"service owner failed\n",
            "worker failure must report on stderr: {stderr_bytes:?}"
        );
        Ok(())
    })
    .await;
    result.map_err(|_| "worker failure supervision deadline exceeded")?
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn service_recovers_noop_with_worker_and_owner_then_stops_on_term() -> Test {
    let db = super::blank_fixture()
        .await
        .map_err(|_| "create database failed")?;
    let root = tempfile::tempdir().map_err(|_| "create root failed")?;
    let run = interrupted_noop(&db.pool).await?;
    let mut child = service(&db.pool, root.path())
        .spawn()
        .map_err(|_| "spawn service failed")?;
    let result = timeout(
        Duration::from_secs(45),
        lifecycle(&db.pool, run, &mut child),
    )
    .await;
    if child
        .try_wait()
        .map_err(|_| "check service failed")?
        .is_none()
    {
        timeout(DEADLINE, child.kill())
            .await
            .map_err(|_| "kill deadline exceeded")?
            .map_err(|_| "kill service failed")?;
    }
    result.map_err(|_| "service lifecycle deadline exceeded")?
}
