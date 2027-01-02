use super::{PROJECT, driver, owner, projects, wait_key};
use scarlett_runtime::flow::store::types::StepKey;
use serde_json::json;
use uuid::Uuid;

const SOURCE: &str = "nodes:\n  confirm:\n    step: ask\n    config: {question: 'Confirm?'}\n    budget: {timeout: 5m}\n";

async fn start_waiting(
    pool: &sqlx::PgPool,
    suffix: &str,
) -> Result<(String, Uuid, StepKey), sqlx::Error> {
    owner::install(pool).await?;
    let project = format!("{PROJECT}-answer-{suffix}-{}", Uuid::new_v4());
    let run = owner::start_yaml(
        pool,
        &project,
        &format!("answer-{suffix}"),
        SOURCE,
        json!({}),
    )
    .await?;
    let (mut owner, _) = driver(pool, run, &format!("answer-{suffix}-owner")).await?;
    for _ in 0..32 {
        owner.tick().await?;
        if wait_key(pool, run).await.is_ok() {
            break;
        }
    }
    let key = wait_key(pool, run).await?;
    Ok((project, run, key))
}

fn answer_dedupe(key: StepKey) -> String {
    format!("step:{}:{}:{}", key.execution, key.firing, key.attempt)
}

async fn answer_count(pool: &sqlx::PgPool, run: Uuid, key: StepKey) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
        .bind(run)
        .bind(answer_dedupe(key))
        .fetch_one(pool)
        .await
}

async fn step_state(pool: &sqlx::PgPool, run: Uuid, key: StepKey) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT state FROM flow.step WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4")
        .bind(run)
        .bind(key.execution)
        .bind(key.firing)
        .bind(key.attempt)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn missing_and_foreign_runs_are_not_found_for_every_key() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let (_, run, live) = start_waiting(pool, "foreign-owner").await?;
    let missing = StepKey {
        run_id: Uuid::new_v4(),
        ..live
    };
    for key in [live, missing] {
        for key in [key, StepKey { firing: -1, ..key }] {
            let answered = owner::answer_execution(pool, "answer-missing", key, json!("yes"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await;
            assert!(matches!(answered, Err(sqlx::Error::RowNotFound)));
        }
    }
    assert_eq!(answer_count(pool, run, live).await?, 0);
    assert_eq!(step_state(pool, run, live).await?, "queued");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn duplicate_answer_same_body_is_idempotent_and_single_use() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    let (project, run, key) = start_waiting(pool, "duplicate-same").await?;
    let actor = scarlett_runtime::api_runs::control::Actor::User("reviewer".into());
    assert!(owner::answer_execution(pool, &project, key, json!("yes"), &actor).await?);
    // Recovery / retry with the identical body reports success again.
    assert!(owner::answer_execution(pool, &project, key, json!("yes"), &actor).await?);
    assert_eq!(owner::inspect(pool, &project, run).await?["human_intervention_count"], 1);
    assert_eq!(answer_count(pool, run, key).await?, 1);
    assert_eq!(step_state(pool, run, key).await?, "done");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn duplicate_answer_different_body_first_wins() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    let (project, run, key) = start_waiting(pool, "duplicate-different").await?;
    assert!(owner::answer_execution(pool, &project, key, json!("yes"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
    assert!(!owner::answer_execution(pool, &project, key, json!("no"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
    assert_eq!(answer_count(pool, run, key).await?, 1);
    assert_eq!(step_state(pool, run, key).await?, "done");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_and_future_execution_answers_are_misses_without_side_effects()
-> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    let (project, run, key) = start_waiting(pool, "stale").await?;
    assert_eq!(key.execution, 0);
    let future = StepKey {
        execution: 1,
        ..key
    };
    assert!(!owner::answer_execution(pool, &project, future, json!("yes"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
    let negative = StepKey {
        execution: -1,
        ..key
    };
    assert!(!owner::answer_execution(pool, &project, negative, json!("yes"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
    // The live step is untouched and still answerable.
    assert_eq!(step_state(pool, run, key).await?, "queued");
    assert_eq!(answer_count(pool, run, key).await?, 0);
    assert!(owner::answer_execution(pool, &project, key, json!("yes"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn queued_cancellation_blocks_answer() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    let (project, run, key) = start_waiting(pool, "cancel-first").await?;
    assert!(owner::cancel_execution(pool, &project, run, key.execution).await?);
    assert!(!owner::answer_execution(pool, &project, key, json!("yes"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
    assert_eq!(step_state(pool, run, key).await?, "queued");
    assert_eq!(answer_count(pool, run, key).await?, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn answer_first_beats_cancellation() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    let (project, run, key) = start_waiting(pool, "answer-first").await?;
    assert!(owner::answer_execution(pool, &project, key, json!("yes"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
    assert!(owner::cancel_execution(pool, &project, run, key.execution).await?);
    assert_eq!(answer_count(pool, run, key).await?, 1);
    assert_eq!(step_state(pool, run, key).await?, "done");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn due_timeout_rejects_answer_and_timeout_wins() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    let (project, run, key) = start_waiting(pool, "timeout-wins").await?;
    let expired = sqlx::query(
        "UPDATE flow.timer SET due_at = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4 AND kind = 'timeout'",
    )
    .bind(run)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(pool)
    .await?;
    assert_eq!(expired.rows_affected(), 1);
    assert!(!owner::answer_execution(pool, &project, key, json!("yes"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
    assert_eq!(answer_count(pool, run, key).await?, 0);
    assert_eq!(step_state(pool, run, key).await?, "queued");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn answer_first_clears_due_timer_and_wins() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    let (project, run, key) = start_waiting(pool, "answer-beats-timeout").await?;
    assert!(owner::answer_execution(pool, &project, key, json!("yes"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
    let timers: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.timer WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4 AND kind IN ('timeout', 'cancel_grace')",
    )
    .bind(run)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(pool)
    .await?;
    assert_eq!(timers, 0);
    assert_eq!(step_state(pool, run, key).await?, "done");
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("running")
    );
    Ok(())
}
