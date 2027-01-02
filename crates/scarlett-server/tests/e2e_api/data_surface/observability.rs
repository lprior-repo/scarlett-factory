use serde_json::json;

use crate::e2e_support::{Caller, Stack};

use super::expect;

async fn seed(
    stack: &Stack,
    project: uuid::Uuid,
    kind: &str,
    id: &str,
    payload: serde_json::Value,
    timestamp: &str,
) -> anyhow::Result<()> {
    sqlx::query(
        "INSERT INTO scarlett_observability_events (kind, id, payload, timestamp, project_id) \
         VALUES ($1, $2, $3, $4::text::timestamptz, $5)",
    )
    .bind(kind)
    .bind(id)
    .bind(payload)
    .bind(timestamp)
    .bind(project)
    .execute(stack.pool())
    .await?;
    Ok(())
}

fn assert_page(call: &crate::e2e_support::Call, key: &str, total: i64, rows: usize) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.json[key].as_array().is_some_and(|items| items.len() == rows)
            && call.json["pagination"]["total"] == total
            && call.json["pagination"]["page"] == 0
            && call.json["pagination"]["perPage"] == 10
            && call.json["pagination"]["hasMore"] == false,
        "unexpected {key} page: {}",
        call.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn observability_signal_lists_and_details_round_trip() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("surface-observability").await?;
    let other = stack.project("surface-observability-other").await?;
    let owner = Caller::project(project);
    let stranger = Caller::project(other);

    seed(&stack, project, "metric", "surface-metric-1", json!({"id":"surface-metric-1","name":"surface_metric","value":13,"traceId":"surface-trace-1"}), "2027-01-01T00:00:00Z").await?;
    seed(&stack, project, "metric", "surface-metric-2", json!({"id":"surface-metric-2","name":"surface_metric","value":7,"traceId":"surface-trace-2"}), "2027-01-02T00:00:00Z").await?;
    seed(&stack, other, "metric", "surface-metric-other", json!({"id":"surface-metric-other","name":"surface_metric","value":99,"traceId":"surface-trace-1"}), "2027-01-03T00:00:00Z").await?;
    seed(&stack, project, "log", "surface-obs-log-1", json!({"id":"surface-obs-log-1","message":"surface obs log","level":"info","traceId":"surface-trace-1"}), "2027-01-01T00:00:00Z").await?;
    seed(&stack, project, "score", "surface-obs-score-1", json!({"id":"surface-obs-score-1","scorerId":"surface-scorer","score":0.75,"traceId":"surface-trace-1"}), "2027-01-01T00:00:00Z").await?;
    seed(&stack, project, "feedback", "surface-feedback-1", json!({"id":"surface-feedback-1","feedbackType":"rating","value":5,"traceId":"surface-trace-1"}), "2027-01-01T00:00:00Z").await?;

    let metrics = stack.get(&owner, "/api/observability/metrics").await?;
    expect(&metrics, 200, "list metrics")?;
    assert_page(&metrics, "metrics", 2, 2)?;
    anyhow::ensure!(
        metrics.json["metrics"][0]["id"] == "surface-metric-2"
            && metrics.json["metrics"][0]["value"] == 7
            && metrics.json["metrics"][1]["id"] == "surface-metric-1"
            && metrics.json["metrics"][1]["value"] == 13,
        "metrics did not round trip in DESC order: {}",
        metrics.text
    );

    let filtered = stack.get(&owner, "/api/observability/metrics?traceId=surface-trace-1").await?;
    expect(&filtered, 200, "filter metrics by trace")?;
    assert_page(&filtered, "metrics", 1, 1)?;
    anyhow::ensure!(filtered.json["metrics"][0]["id"] == "surface-metric-1", "{}", filtered.text);

    let by_name = stack.get(&owner, "/api/observability/metrics?name=surface_metric").await?;
    expect(&by_name, 200, "filter metrics by name")?;
    assert_page(&by_name, "metrics", 2, 2)?;

    let hidden = stack.get(&stranger, "/api/observability/metrics").await?;
    expect(&hidden, 200, "stranger metrics")?;
    assert_page(&hidden, "metrics", 1, 1)?;
    anyhow::ensure!(hidden.json["metrics"][0]["id"] == "surface-metric-other", "{}", hidden.text);

    let detail = stack.get(&owner, "/api/observability/metrics/surface-metric-1").await?;
    expect(&detail, 200, "metric detail")?;
    anyhow::ensure!(
        detail.json["record"] == json!({"id":"surface-metric-1","name":"surface_metric","value":13,"traceId":"surface-trace-1"}),
        "metric detail did not round trip: {}",
        detail.text
    );
    let missing_detail = stack.get(&owner, "/api/observability/metrics/surface-metric-other").await?;
    expect(&missing_detail, 200, "cross-project metric detail")?;
    anyhow::ensure!(missing_detail.json["record"].is_null(), "{}", missing_detail.text);

    let logs = stack.get(&owner, "/api/observability/logs?traceId=surface-trace-1").await?;
    expect(&logs, 200, "list observability logs")?;
    assert_page(&logs, "logs", 1, 1)?;
    anyhow::ensure!(logs.json["logs"][0]["message"] == "surface obs log", "{}", logs.text);
    let log_detail = stack.get(&owner, "/api/observability/logs/surface-obs-log-1").await?;
    expect(&log_detail, 200, "log detail")?;
    anyhow::ensure!(
        log_detail.json["record"] == json!({"id":"surface-obs-log-1","message":"surface obs log","level":"info","traceId":"surface-trace-1"}),
        "log detail did not round trip: {}",
        log_detail.text
    );

    let scores = stack.get(&owner, "/api/observability/scores").await?;
    expect(&scores, 200, "list observability scores")?;
    assert_page(&scores, "scores", 1, 1)?;
    anyhow::ensure!(scores.json["scores"][0]["score"] == 0.75, "{}", scores.text);
    let score_detail = stack.get(&owner, "/api/observability/scores/surface-obs-score-1").await?;
    expect(&score_detail, 200, "score detail")?;
    anyhow::ensure!(
        score_detail.json["score"] == json!({"id":"surface-obs-score-1","scorerId":"surface-scorer","score":0.75,"traceId":"surface-trace-1"}),
        "score detail did not round trip: {}",
        score_detail.text
    );

    let feedback = stack.get(&owner, "/api/observability/feedback").await?;
    expect(&feedback, 200, "list feedback")?;
    assert_page(&feedback, "feedback", 1, 1)?;
    anyhow::ensure!(
        feedback.json["feedback"][0]["value"] == 5
            && feedback.json["feedback"][0]["reviewStatus"] == "needs-review"
            && feedback.json["feedback"][0]["timestamp"] == "2027-01-01T00:00:00.000Z",
        "feedback projection did not round trip: {}",
        feedback.text
    );
    let feedback_detail = stack.get(&owner, "/api/observability/feedback/surface-feedback-1").await?;
    expect(&feedback_detail, 200, "feedback detail")?;
    anyhow::ensure!(
        feedback_detail.json["feedback"]["id"] == "surface-feedback-1"
            && feedback_detail.json["feedback"]["reviewStatus"] == "needs-review"
            && feedback_detail.json["feedback"]["timestamp"] == "2027-01-01T00:00:00.000Z",
        "feedback detail did not round trip: {}",
        feedback_detail.text
    );

    let empty = stack.get(&owner, "/api/observability/metrics?name=never-seen").await?;
    expect(&empty, 200, "empty metrics")?;
    anyhow::ensure!(empty.json["metrics"] == json!([]) && empty.json["pagination"]["total"] == 0, "{}", empty.text);
    expect(&stack.get(&owner, "/api/observability/metrics?mode=sideways").await?, 400, "invalid mode")?;
    expect(&stack.get(&Caller::local(), "/api/observability/metrics").await?, 400, "observability requires a project")?;
    Ok(())
}
