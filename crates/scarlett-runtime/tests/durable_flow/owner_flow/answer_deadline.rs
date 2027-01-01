use super::{PROJECT, driver, owner, projects, wait_key};
use serde_json::json;

const SOURCE: &str = "nodes:
  confirm:
    step: ask
    config: {question: 'Confirm?'}
    budget: {timeout: 5m}
";

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn due_timeout_rejects_answer_before_owner_tick() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "answer-deadline", SOURCE, json!({})).await?;
    let (mut owner, _) = driver(pool, run, "answer-deadline-owner").await?;
    owner.tick().await?;
    let key = wait_key(pool, run).await?;
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["questions"][0]["question"], "Confirm?");

    let expired = sqlx::query(
        "UPDATE flow.timer SET due_at = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND kind = 'timeout'",
    )
    .bind(run)
    .execute(pool)
    .await?;
    assert_eq!(expired.rows_affected(), 1);
    let due = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(due["status"], "running");
    assert_eq!(due["questions"], json!([]));
    assert!(!owner::answer_execution(pool, PROJECT, key, json!("yes")).await?);
    assert_eq!(wait_key(pool, run).await?, key);
    let answers: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
            .bind(run)
            .bind(format!(
                "step:{}:{}:{}",
                key.execution, key.firing, key.attempt
            ))
            .fetch_one(pool)
            .await?;
    assert_eq!(answers, 0);

    for _ in 0..16 {
        owner.tick().await?;
        if projects::status(pool, PROJECT, run).await?.as_deref() == Some("failed") {
            break;
        }
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "failed");
    assert_eq!(report["outcomes"][0]["node"], "confirm");
    assert_eq!(report["outcomes"][0]["status"], "timed_out");
    Ok(())
}
