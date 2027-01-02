use scarlett_runtime::flow::{owner::{self, Resumed}, store::budget};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use super::agent_api_support::{self, PROJECT, Test};

async fn paused(pool: &PgPool, run: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT NOT isfinite(t.due_at) FROM flow.timer t JOIN flow.run r USING (run_id) WHERE r.project_id=$1 AND t.run_id=$2 AND t.kind='run_stall'")
        .bind(PROJECT).bind(run).fetch_one(pool).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn person_wait_pauses_and_answer_resumes_run_clock() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    agent_api_support::budget(pool).await?;
    let source = "stall_timeout: 200ms\nnodes:\n  gate:\n    step: ask\n    config: {question: approve}\n    next: work\n  work:\n    step: model\n    config: {prompt: proceed}\n";
    let run = owner::start_yaml(pool, PROJECT, "person-clock", source, json!({})).await?;
    let mut driver = agent_api_support::owner(pool, run, "person-clock-owner").await?;
    driver.tick().await?;
    let waiting = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(waiting.len(), 1);
    assert!(paused(pool, run).await?);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    driver.tick().await?;
    assert_eq!(agent_api_support::status(pool, run).await?, "running");
    assert_eq!(owner::resume(pool, PROJECT, waiting[0].key, json!("yes")).await?, Resumed::Accepted);
    for _ in 0..4 { driver.tick().await?; }
    assert!(!paused(pool, run).await?);
    sqlx::query("UPDATE flow.timer t SET due_at=clock_timestamp()-interval '1 second' FROM flow.run r WHERE r.run_id=t.run_id AND r.project_id=$1 AND t.run_id=$2 AND t.kind='run_stall'")
        .bind(PROJECT).bind(run).execute(pool).await?;
    for _ in 0..8 { driver.tick().await?; }
    assert_eq!(agent_api_support::status(pool, run).await?, "cancelled");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn budget_wait_pauses_and_approval_resumes_run_clock() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    agent_api_support::budget(pool).await?;
    let source = "stall_timeout: 200ms\nnodes:\n  work:\n    step: model\n    config: {prompt: proceed}\n";
    let run = owner::start_yaml(pool, PROJECT, "budget-clock", source, json!({})).await?;
    let mut driver = agent_api_support::owner(pool, run, "budget-clock-owner").await?;
    driver.tick().await?;
    assert!(!paused(pool, run).await?);
    let (execution, seq): (i32, i64) = sqlx::query_as("SELECT execution,next_seq FROM flow.run WHERE project_id=$1 AND run_id=$2")
        .bind(PROJECT).bind(run).fetch_one(pool).await?;
    let mut tx = pool.begin().await?;
    assert!(budget::mark_waiting_for_budget_fenced(&mut tx, run, execution, seq, 1_000_000).await?);
    tx.commit().await?;
    assert!(paused(pool, run).await?);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    driver.tick().await?;
    assert_eq!(agent_api_support::status(pool, run).await?, "waiting-budget");
    sqlx::query("UPDATE flow.budget SET ceiling=2000000 WHERE project_id=$1")
        .bind(PROJECT).execute(pool).await?;
    assert_eq!(budget::requeue_waiting_budget(pool).await?, 1);
    assert!(!paused(pool, run).await?);
    sqlx::query("UPDATE flow.timer t SET due_at=clock_timestamp()-interval '1 second' FROM flow.run r WHERE r.run_id=t.run_id AND r.project_id=$1 AND t.run_id=$2 AND t.kind='run_stall'")
        .bind(PROJECT).bind(run).execute(pool).await?;
    for _ in 0..8 { driver.tick().await?; }
    assert_eq!(agent_api_support::status(pool, run).await?, "cancelled");
    Ok(())
}
