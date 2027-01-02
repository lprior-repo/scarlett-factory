use serde_json::json;

use crate::e2e_support::{Caller, Stack};

use super::expect;

fn score_body(id: &str, run: &str, trace: &str, span: &str) -> serde_json::Value {
    json!({"score":{
        "id":id,
        "scorerId":"surface-scorer",
        "entityId":"surface-entity-1",
        "entityType":"CUSTOM",
        "runId":run,
        "traceId":trace,
        "spanId":span,
        "score":0.75,
        "source":"LIVE",
        "reason":"surface reason",
        "input":{"question":"q"},
        "output":{"answer":"a"},
        "scorer":{"name":"surface-scorer"}
    }})
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn scores_write_read_filters_and_scorer_registry() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = Caller::project(stack.project("surface-scores").await?);
    let stranger = Caller::project(stack.project("surface-scores-other").await?);

    let saved = stack
        .post(&owner, "/api/scores", &score_body("surface-score-1", "surface-run-1", "surface-trace-1", "surface-span-1"))
        .await?;
    expect(&saved, 200, "save score")?;
    anyhow::ensure!(
        saved.json["score"]["id"] == "surface-score-1"
            && saved.json["score"]["runId"] == "surface-run-1"
            && saved.json["score"]["score"] == 0.75,
        "{}",
        saved.text
    );

    let saved = stack
        .post(&owner, "/api/scores", &score_body("surface-score-2", "surface-run-1", "surface-trace-2", "surface-span-2"))
        .await?;
    expect(&saved, 200, "save second score")?;
    let saved = stack
        .post(&stranger, "/api/scores", &score_body("surface-score-other", "surface-run-1", "surface-trace-other", "surface-span-other"))
        .await?;
    expect(&saved, 200, "save stranger score")?;

    let by_run = stack.get(&owner, "/api/scores/run/surface-run-1").await?;
    expect(&by_run, 200, "list scores by run")?;
    anyhow::ensure!(
        by_run.json["pagination"]["total"] == 2
            && by_run.json["scores"].as_array().is_some_and(|rows| rows.len() == 2),
        "{}",
        by_run.text
    );

    let by_entity = stack
        .get(&owner, "/api/scores/entity/CUSTOM/surface-entity-1")
        .await?;
    expect(&by_entity, 200, "list scores by entity")?;
    anyhow::ensure!(
        by_entity.json["pagination"]["total"] == 2
            && by_entity.json["scores"].as_array().is_some_and(|rows| {
                rows.len() == 2
                    && rows.iter().any(|row| row["id"] == "surface-score-1")
                    && rows.iter().any(|row| row["id"] == "surface-score-2")
            }),
        "{}",
        by_entity.text
    );

    let by_scorer = stack.get(&owner, "/api/scores/scorer/surface-scorer").await?;
    expect(&by_scorer, 200, "list scores by scorer")?;
    anyhow::ensure!(
        by_scorer.json["pagination"]["total"] == 2
            && by_scorer.json["scores"].as_array().is_some_and(|rows| {
                rows.len() == 2 && rows.iter().all(|row| row["scorerId"] == "surface-scorer")
            }),
        "{}",
        by_scorer.text
    );
    let unknown_scorer = stack.get(&owner, "/api/scores/scorer/surface-unknown-scorer").await?;
    expect(&unknown_scorer, 200, "unknown scorer scores")?;
    anyhow::ensure!(
        unknown_scorer.json["pagination"]["total"] == 0 && unknown_scorer.json["scores"] == json!([]),
        "{}",
        unknown_scorer.text
    );

    let bad_entity = stack
        .get(&owner, "/api/scores/entity/NOT_A_TYPE/surface-entity-1")
        .await?;
    expect(&bad_entity, 400, "invalid entity type")?;

    let hidden = stack.get(&stranger, "/api/scores/run/surface-run-1").await?;
    expect(&hidden, 200, "stranger run scores")?;
    anyhow::ensure!(
        hidden.json["pagination"]["total"] == 1
            && hidden.json["scores"][0]["id"] == "surface-score-other",
        "{}",
        hidden.text
    );

    let missing = stack.get(&owner, "/api/scores/run/never-existed").await?;
    expect(&missing, 200, "missing run scores")?;
    anyhow::ensure!(
        missing.json["pagination"]["total"] == 0 && missing.json["scores"] == json!([]),
        "{}",
        missing.text
    );

    expect(
        &stack.get(&owner, "/api/scores/run/surface-run-1?page=abc").await?,
        400,
        "invalid page",
    )?;
    expect(
        &stack.get(&Caller::local(), "/api/scores/run/surface-run-1").await?,
        401,
        "scores require auth",
    )?;

    let scorers = stack.get(&owner, "/api/scores/scorers").await?;
    expect(&scorers, 200, "list scorer registry")?;
    anyhow::ensure!(
        scorers.json == json!({}),
        "embedded scorer registry should be empty: {}",
        scorers.text
    );
    expect(
        &stack.get(&owner, "/api/scores/scorers/surface-unknown").await?,
        200,
        "unknown scorer id returns null",
    )?;
    let unknown = stack.get(&owner, "/api/scores/scorers/surface-unknown").await?;
    anyhow::ensure!(unknown.json.is_null(), "expected null: {}", unknown.text);

    let invalid = stack
        .post(&owner, "/api/scores", &json!({"score":{"scorerId":"x"}}))
        .await?;
    expect(&invalid, 400, "invalid score body")?;
    Ok(())
}
