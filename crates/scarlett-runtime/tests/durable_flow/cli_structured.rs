use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use sqlx::ConnectOptions;
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

#[cfg(unix)]
mod restart;

type TestResult<T = ()> = Result<T, &'static str>;
const COMMAND_DEADLINE: Duration = Duration::from_secs(15);
const STOP_DEADLINE: Duration = Duration::from_secs(5);
const SOURCE: &str = include_str!("../../../scarlett-flow/examples/structured.yaml");

struct Cli<'a> {
    database_url: &'a str,
    directory: &'a Path,
}

impl Cli<'_> {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_scarlett-flow"));
        command
            .env_clear()
            .env("DATABASE_URL", self.database_url)
            .current_dir(self.directory)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        command
    }

    async fn json(&self, args: &[&str]) -> TestResult<Value> {
        let mut output = tempfile::tempfile().map_err(|_| "create CLI output file failed")?;
        let writer = output
            .try_clone()
            .map_err(|_| "duplicate output file failed")?;
        let mut child = self
            .command(args)
            .stdout(writer)
            .spawn()
            .map_err(|_| "spawn CLI failed")?;
        let status = match timeout(COMMAND_DEADLINE, child.wait()).await {
            Ok(status) => status.map_err(|_| "wait for CLI failed")?,
            Err(_) => {
                force_stop(&mut child).await?;
                return Err("CLI command deadline exceeded");
            }
        };
        if !status.success() {
            return Err("CLI command failed; output suppressed");
        }
        output
            .seek(SeekFrom::Start(0))
            .map_err(|_| "seek CLI output failed")?;
        let mut bytes = Vec::new();
        output
            .take(1_048_577)
            .read_to_end(&mut bytes)
            .map_err(|_| "read CLI output failed")?;
        if bytes.len() > 1_048_576 {
            return Err("CLI output exceeds limit");
        }
        serde_json::from_slice(&bytes).map_err(|_| "CLI output is not JSON")
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn structured_cli_install_start_serve_show_is_durable_and_idempotent() -> TestResult {
    let db = super::blank_fixture()
        .await
        .map_err(|_| "create disposable database failed")?;
    let database_url = db.pool.connect_options().to_url_lossy();
    let files = tempfile::tempdir().map_err(|_| "create CLI fixture directory failed")?;
    std::fs::write(files.path().join("structured.yaml"), SOURCE)
        .map_err(|_| "write workflow failed")?;
    std::fs::write(files.path().join("context.json"), "{}").map_err(|_| "write context failed")?;
    let cli = Cli {
        database_url: database_url.as_str(),
        directory: files.path(),
    };
    let installed = cli.json(&["install"]).await?;
    assert!(
        installed
            .get("shards")
            .and_then(Value::as_array)
            .is_some_and(|shards| !shards.is_empty())
    );
    cli.json(&["validate", "--yaml", "structured.yaml"]).await?;
    let run = start(&cli).await?;
    assert_eq!(start(&cli).await?, run);
    let mut service = cli
        .command(&[
            "serve",
            "--owner",
            "cli-structured-owner",
            "--machine",
            "cli-structured-machine",
        ])
        .spawn()
        .map_err(|_| "spawn CLI serve failed")?;
    let result = timeout(
        Duration::from_secs(45),
        await_success(&cli, &mut service, run),
    )
    .await;
    let stopped = stop(&mut service).await;
    result.map_err(|_| "workflow completion deadline exceeded")??;
    stopped?;
    assert_eq!(start(&cli).await?, run);
    let report = show(&cli, run).await?;
    verify(&report)?;
    Ok(())
}

async fn start(cli: &Cli<'_>) -> TestResult<Uuid> {
    start_with_key(cli, "same-key").await
}

async fn start_with_key(cli: &Cli<'_>, key: &str) -> TestResult<Uuid> {
    let report = cli
        .json(&[
            "start",
            "--project",
            "cli-structured",
            "--key",
            key,
            "--yaml",
            "structured.yaml",
            "--context",
            "context.json",
            "--approved",
        ])
        .await?;
    let run = report
        .get("run")
        .and_then(Value::as_str)
        .ok_or("start omitted run ID")?;
    Uuid::parse_str(run).map_err(|_| "start returned invalid run ID")
}

async fn show(cli: &Cli<'_>, run: Uuid) -> TestResult<Value> {
    cli.json(&[
        "show",
        "--project",
        "cli-structured",
        "--run",
        &run.to_string(),
    ])
    .await
}

async fn await_success(cli: &Cli<'_>, service: &mut Child, run: Uuid) -> TestResult {
    for _ in 0..100 {
        if service
            .try_wait()
            .map_err(|_| "check serve status failed")?
            .is_some()
        {
            return Err("CLI serve exited before completion");
        }
        let report = show(cli, run).await?;
        if report.get("status").and_then(Value::as_str) == Some("success") {
            return Ok(());
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err("workflow did not complete within polling bound")
}

fn verify(report: &Value) -> TestResult {
    assert_eq!(
        report.get("status").and_then(Value::as_str),
        Some("success")
    );
    assert_eq!(report.get("result").and_then(Value::as_i64), Some(42));
    assert!(report.get("history_error").is_none());
    let outcomes = report
        .get("outcomes")
        .and_then(Value::as_array)
        .ok_or("missing replay outcomes")?;
    assert_eq!(outcomes.len(), 6);
    for (name, value) in [
        ("seed", 20),
        ("double", 40),
        ("delta", 2),
        ("combine", 42),
        ("done", 42),
    ] {
        let outcome = outcomes
            .iter()
            .find(|item| item.get("node").and_then(Value::as_str) == Some(name))
            .ok_or("missing persisted output")?;
        assert_eq!(outcome.get("output").and_then(Value::as_i64), Some(value));
    }
    Ok(())
}

async fn force_stop(child: &mut Child) -> TestResult<std::process::ExitStatus> {
    child
        .start_kill()
        .map_err(|_| "kill owned CLI process failed")?;
    timeout(STOP_DEADLINE, child.wait())
        .await
        .map_err(|_| "owned CLI reap deadline exceeded")?
        .map_err(|_| "reap owned CLI process failed")
}

async fn stop(child: &mut Child) -> TestResult {
    if child
        .try_wait()
        .map_err(|_| "check owned serve process failed")?
        .is_some()
    {
        return Err("serve exited before shutdown");
    }
    let raw = child.id().ok_or("owned serve process has no ID")?;
    let raw = i32::try_from(raw).map_err(|_| "owned serve process ID out of range")?;
    let pid = rustix::process::Pid::from_raw(raw).ok_or("invalid owned serve process ID")?;
    if rustix::process::kill_process(pid, rustix::process::Signal::TERM).is_err() {
        force_stop(child).await?;
        return Err("signal owned serve process failed");
    }
    match timeout(STOP_DEADLINE, child.wait()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(_) => Err("owned serve did not stop successfully"),
        Err(_) => {
            force_stop(child).await?;
            Err("serve graceful shutdown deadline exceeded")
        }
    }
}
