use serde_json::json;

use crate::e2e_support::{Caller, Stack};

use super::expect;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn log_transports_and_run_logs_round_trip() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("surface-logs").await?;
    let other = stack.project("surface-logs-other").await?;
    let owner = Caller::project(project);
    let stranger = Caller::project(other);

    let transports = stack.get(&Caller::local(), "/api/logs/transports").await?;
    expect(&transports, 200, "list log transports")?;
    anyhow::ensure!(
        transports.json["transports"] == json!(["postgres"]),
        "local postgres transport missing: {}",
        transports.text
    );

    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind, id, payload, timestamp, project_id) \
         VALUES ('log', $1, $2, now(), $3)",
    )
    .bind("surface-log-1")
    .bind(json!({
        "logId": "surface-log-1",
        "runId": "surface-run-1",
        "traceId": "surface-trace-1",
        "spanId": "surface-span-1",
        "message": "surface log message",
        "level": "info",
        "serviceName": "surface-service",
        "timestamp": "2027-01-01T00:00:00.000Z"
    }))
    .bind(project)
    .execute(stack.pool())
    .await?;
    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind, id, payload, timestamp, project_id) \
         VALUES ('log', $1, $2, now(), $3)",
    )
    .bind("surface-log-other")
    .bind(json!({
        "logId": "surface-log-other",
        "runId": "surface-run-1",
        "message": "other project log",
        "level": "error"
    }))
    .bind(other)
    .execute(stack.pool())
    .await?;

    let logs = stack
        .get(&owner, "/api/logs/surface-run-1?transportId=postgres")
        .await?;
    expect(&logs, 200, "list logs by run id")?;
    anyhow::ensure!(logs.json["total"] == 1, "unexpected log total: {}", logs.text);
    let record = &logs.json["logs"][0];
    anyhow::ensure!(
        record["logId"] == "surface-log-1"
            && record["msg"] == "surface log message"
            && record["name"] == "surface-service"
            && record["runId"] == "surface-run-1",
        "log fields did not round trip: {}",
        logs.text
    );

    let hidden = stack
        .get(&stranger, "/api/logs/surface-run-1?transportId=postgres")
        .await?;
    expect(&hidden, 200, "other project logs")?;
    anyhow::ensure!(hidden.json["total"] == 1, "{}", hidden.text);
    anyhow::ensure!(
        hidden.json["logs"][0]["logId"] == "surface-log-other",
        "log leaked across projects: {}",
        hidden.text
    );
    let missing = stack
        .get(&owner, "/api/logs/missing-run?transportId=postgres")
        .await?;
    expect(&missing, 200, "missing run logs")?;
    anyhow::ensure!(missing.json["total"] == 0 && missing.json["logs"] == json!([]), "{}", missing.text);

    expect(
        &stack.get(&Caller::local(), "/api/logs/surface-run-1?transportId=postgres").await?,
        400,
        "logs require a project",
    )?;
    expect(
        &stack.get(&owner, "/api/logs/surface-run-1").await?,
        400,
        "transport id required",
    )?;
    let unknown = stack
        .get(&owner, "/api/logs/surface-run-1?transportId=unknown")
        .await?;
    expect(&unknown, 200, "unknown transport")?;
    anyhow::ensure!(unknown.json["total"] == 0, "{}", unknown.text);
    expect(
        &stack.get(&owner, "/api/logs/surface-run-1?transportId=postgres&logLevel=verbose").await?,
        400,
        "invalid log level",
    )?;
    Ok(())
}
