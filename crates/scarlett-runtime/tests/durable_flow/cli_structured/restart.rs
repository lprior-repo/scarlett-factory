use std::os::unix::process::ExitStatusExt;

use serde_json::json;
use sqlx::PgPool;

use super::*;

const QUESTION: &str = "nodes:
  begin: {step: noop, config: {seed: 17}, next: confirm}
  confirm: {step: ask, config: {question: Ready}}
";
const FIRST: &str = "cli-first";
const REPLACEMENT: &str = "cli-replacement";
const RESTART: &str = "cli-restart";

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn native_service_restart_recovers_committed_work() -> TestResult {
    let db = super::super::blank_fixture()
        .await
        .map_err(|_| "create disposable database failed")?;
    let database_url = db.pool.connect_options().to_url_lossy();
    let files = tempfile::tempdir().map_err(|_| "create CLI fixture directory failed")?;
    let cli = Cli {
        database_url: database_url.as_str(),
        directory: files.path(),
    };
    for (name, contents) in [
        ("structured.yaml", QUESTION),
        ("context.json", "{}"),
        ("answer.json", r#""confirmed""#),
        ("duplicate.json", r#""changed""#),
    ] {
        std::fs::write(cli.directory.join(name), contents)
            .map_err(|_| "write CLI fixture failed")?;
    }
    cli.json(&["install"]).await?;
    let run = start(&cli).await?;
    let mut first = serve(&cli, FIRST)?;
    let cut = committed_question(&db.pool, run, FIRST, &mut first).await;
    let status = force_stop(&mut first).await?;
    let initial_lease = cut?;
    assert_eq!(
        status.signal(),
        Some(rustix::process::Signal::KILL.as_raw())
    );

    let mut replacement = serve(&cli, REPLACEMENT)?;
    let recovered = recover(&cli, &db.pool, run, initial_lease, &mut replacement).await;
    let stopped = stop(&mut replacement).await;
    recovered?;
    stopped?;
    let terminal = show(&cli, run).await?;
    verify_terminal(&terminal)?;

    let mut restarted = serve(&cli, RESTART)?;
    let replay = after_restart(&cli, &db.pool, run, &mut restarted).await;
    let stopped = stop(&mut restarted).await;
    replay?;
    stopped?;
    let persisted = show(&cli, run).await?;
    assert_eq!(persisted, terminal);
    verify_steps(&db.pool, run).await
}

fn serve(cli: &Cli<'_>, owner: &str) -> TestResult<Child> {
    cli.command(&["serve", "--owner", owner, "--machine", owner])
        .spawn()
        .map_err(|_| "spawn CLI serve failed")
}

// A second connection observes the committed wait, not merely an in-process event.
// Allow the real 30-second shard lease to expire; never edit the lease in the test.
async fn committed_question(
    pool: &PgPool,
    run: Uuid,
    owner: &str,
    service: &mut Child,
) -> TestResult<i64> {
    timeout(Duration::from_secs(50), async {
        for _ in 0..200 {
            if service
                .try_wait()
                .map_err(|_| "check serve status failed")?
                .is_some()
            {
                return Err("serve exited before owning the question");
            }
            let lease: Option<i64> = sqlx::query_scalar(
                "SELECT h.lease_no FROM flow.run r JOIN flow.shard h USING (shard)
                 JOIN flow.step s ON s.run_id = r.run_id
                 WHERE r.run_id = $1 AND r.status = 'running' AND h.lease_owner = $2
                   AND h.lease_until > clock_timestamp() AND s.execution = 0
                   AND s.firing = 2 AND s.attempt = 1 AND s.queue = 'wait' AND s.state = 'queued'
                   AND EXISTS (SELECT 1 FROM flow.step b WHERE b.run_id = r.run_id
                     AND b.execution = 0 AND b.firing = 1 AND b.attempt = 1 AND b.state = 'done')",
            )
            .bind(run)
            .bind(owner)
            .fetch_optional(pool)
            .await
            .map_err(|_| "read committed question failed")?;
            if let Some(lease) = lease {
                return Ok(lease);
            }
            sleep(Duration::from_millis(200)).await;
        }
        Err("serve did not take ownership of the committed question")
    })
    .await
    .map_err(|_| "question ownership deadline exceeded")?
}

async fn answer(cli: &Cli<'_>, run: Uuid, file: &str) -> TestResult<Value> {
    cli.json(&[
        "answer",
        "--project",
        "cli-structured",
        "--run",
        &run.to_string(),
        "--execution",
        "0",
        "--firing",
        "2",
        "--attempt",
        "1",
        "--value",
        file,
    ])
    .await
}

async fn recover(
    cli: &Cli<'_>,
    pool: &PgPool,
    run: Uuid,
    initial: i64,
    service: &mut Child,
) -> TestResult {
    let lease = committed_question(pool, run, REPLACEMENT, service).await?;
    if lease <= initial {
        return Err("replacement did not acquire a fresh fence");
    }
    if answer(cli, run, "answer.json").await? != json!({"accepted": true}) {
        return Err("replacement question was not answerable");
    }
    timeout(Duration::from_secs(45), await_success(cli, service, run))
        .await
        .map_err(|_| "recovered workflow completion deadline exceeded")?
}

async fn after_restart(cli: &Cli<'_>, pool: &PgPool, run: Uuid, service: &mut Child) -> TestResult {
    // A terminal run won't cause discovery. Prove this owner is actually serving
    // with a distinct key before checking redelivery against the completed run.
    let probe = start_with_key(cli, "readiness-probe").await?;
    committed_question(pool, probe, RESTART, service).await?;
    if probe == run || start(cli).await? != run {
        return Err("restart did not preserve start identity");
    }
    if answer(cli, run, "duplicate.json").await? != json!({"accepted": false}) {
        return Err("restart accepted a duplicate answer");
    }
    Ok(())
}

fn verify_terminal(report: &Value) -> TestResult {
    assert_eq!(report.get("status"), Some(&json!("success")));
    assert_eq!(report.get("result"), Some(&json!("confirmed")));
    assert_eq!(report.get("current_execution"), Some(&json!(0)));
    assert_eq!(report.get("errors"), Some(&json!([])));
    assert_eq!(report.get("active"), Some(&json!([])));
    assert!(report.get("next_seq").and_then(Value::as_u64).is_some());
    let outcomes = report
        .get("outcomes")
        .and_then(Value::as_array)
        .ok_or("missing replay outcomes")?;
    let [begin, confirm] = outcomes.as_slice() else {
        return Err("expected exactly two replay outcomes");
    };
    assert_eq!(begin.get("node"), Some(&json!("begin")));
    assert_eq!(begin.get("output"), Some(&json!({"seed": 17})));
    assert_eq!(confirm.get("node"), Some(&json!("confirm")));
    assert_eq!(confirm.get("output"), Some(&json!("confirmed")));
    Ok(())
}

async fn verify_steps(pool: &PgPool, run: Uuid) -> TestResult {
    let steps: Vec<(i32, i64, i32, String)> = timeout(COMMAND_DEADLINE, sqlx::query_as(
        "SELECT execution, firing, attempt, state FROM flow.step WHERE run_id = $1 ORDER BY firing LIMIT 3",
    ).bind(run).fetch_all(pool)).await.map_err(|_| "step check deadline exceeded")?
        .map_err(|_| "read completed steps failed")?;
    assert_eq!(steps, [(0, 1, 1, "done".into()), (0, 2, 1, "done".into())]);
    Ok(())
}
