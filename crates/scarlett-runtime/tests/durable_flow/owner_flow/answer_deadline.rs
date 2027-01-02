use super::{driver, owner, projects, wait_key, PROJECT};
use serde_json::json;
use uuid::Uuid;

const SOURCE: &str = "nodes:
  confirm:
    step: ask
    config:
      question: 'Confirm?'
      prompt: 'Choose a release'
      question_type: multiple_choice
      options:
        - {key: 'yes', label: 'Yes', description: 'Ship now', preview: 'Release notes'}
        - {key: 'no', label: 'No', description: 'Wait'}
    budget: {timeout: 5m}
";

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn due_timeout_rejects_answer_before_owner_tick() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-answer-deadline-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "answer-deadline", SOURCE, json!({})).await?;
    let (mut owner, _) = driver(pool, run, "answer-deadline-owner").await?;
    for _ in 0..32 {
        owner.tick().await?;
        if wait_key(pool, run).await.is_ok() {
            break;
        }
    }
    let key = wait_key(pool, run).await?;
    let before = owner::inspect(pool, &project, run).await?;
    assert_eq!(before["status"], "running");
    assert_eq!(before["questions"][0]["node"], "confirm");
    assert_eq!(before["questions"][0]["question"], "Confirm?");
    assert_eq!(before["questions"][0]["context"], "Choose a release");
    assert_eq!(before["questions"][0]["question_type"], "multiple_choice");
    assert_eq!(before["questions"][0]["options"][0]["description"], "Ship now");
    assert_eq!(before["questions"][0]["options"][0]["preview"], "Release notes");
    let deadline: String = sqlx::query_scalar(
        "SELECT due_at::text FROM flow.timer WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4 AND kind = 'timeout'",
    )
    .bind(run).bind(key.execution).bind(key.firing).bind(key.attempt)
    .fetch_one(pool).await?;
    assert_eq!(before["questions"][0]["deadline"], deadline);

    // Make the timeout due without letting the owner process it.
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

    // The report hides the question once the timer is due, but the run is
    // still running and no owner tick has consumed the timer yet.
    let due = owner::inspect(pool, &project, run).await?;
    assert_eq!(due["status"], "running");
    assert_eq!(due["questions"], json!([]));

    // The answer is rejected and leaves no durable answer behind.
    assert!(!owner::answer_execution(pool, &project, key, json!("yes"), &scarlett_runtime::api_runs::control::Actor::System("test".into())).await?);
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

    // The normal timeout wins once the owner processes the due timer.
    for _ in 0..32 {
        owner.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("failed") {
            break;
        }
    }
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["status"], "failed");
    let outcome = report["outcomes"]
        .as_array()
        .and_then(|outcomes| outcomes.iter().find(|item| item["node"] == "confirm"))
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(outcome["status"], "timed_out");
    Ok(())
}
