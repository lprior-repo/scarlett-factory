use scarlett_runtime::flow::owner;
use serde_json::json;

use super::agent_api_support::{Fleet, PROJECT, Test, budget, result, status};

const SINGLE: &str = "nodes: {answer: {step: model, config: {prompt: answer, input: '${{ params.n }}'}}}\n";

#[tokio::test]
async fn one_step_run_returns_its_computed_value() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "single", SINGLE, json!({"params":{"n":17}})).await?;
    let mut fleet = Fleet::new(pool, "single-owner");
    assert_eq!(fleet.drive(pool, run).await?, ["answer"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"node":"answer","saw":17}));
    Ok(())
}

#[tokio::test]
async fn cancellation_before_first_tick_prevents_step_execution() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "early-cancel", SINGLE, json!({"params":{"n":17}})).await?;
    assert!(owner::cancel_execution(pool, PROJECT, run, 0).await?);
    let mut fleet = Fleet::new(pool, "early-cancel-owner");
    assert!(fleet.drive(pool, run).await?.is_empty());
    assert_eq!(status(pool, run).await?, "cancelled");
    assert!(fleet.drive(pool, run).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn absent_execution_nodes_leave_no_run_and_allow_corrected_submission() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    for source in ["", "{}", "nodes: {}\n"] {
        assert!(owner::start_yaml(pool, PROJECT, "admission", source, json!({})).await.is_err());
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1")
            .bind(PROJECT).fetch_one(pool).await?;
        assert_eq!(count, 0);
    }
    let run = owner::start_yaml(pool, PROJECT, "admission", SINGLE, json!({"params":{"n":23}})).await?;
    let mut fleet = Fleet::new(pool, "admission-owner");
    assert_eq!(fleet.drive(pool, run).await?, ["answer"]);
    assert_eq!(result(pool, run).await?, json!({"node":"answer","saw":23}));
    Ok(())
}
