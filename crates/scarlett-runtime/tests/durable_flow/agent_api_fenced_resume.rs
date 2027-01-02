use scarlett_runtime::flow::owner::{self, Resumed};
use serde_json::json;

use super::agent_api_support::{PROJECT, Test, budget, drive, owner as driver};

const ASK: &str = "nodes: {gate: {step: ask, config: {question: 'approve?'}}}\n";
const ASK_BODY: &str = r#"{"kind":"ask","node":"extra","config":{"question":"more?"},"inputs":[],"generation":0,"scope":0,"workspace":null}"#;
const SLEEP_BODY: &str = r#"{"kind":"sleep","node":"pause","config":{},"inputs":[],"generation":0,"scope":0,"workspace":null}"#;

#[tokio::test]
async fn resume_after_an_accepted_cancellation_is_refused() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ASK, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    let key = owner::suspensions(pool, PROJECT, run).await?[0].key;
    assert!(owner::cancel_execution(pool, PROJECT, run, 0).await?);
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    assert_eq!(owner::resume(pool, PROJECT, key, json!("late")).await?, Resumed::NotSuspended);
    assert_eq!(owner::resume_only(pool, PROJECT, run, json!("late")).await?, Resumed::NotSuspended);
    Ok(())
}

#[tokio::test]
async fn cancelling_one_run_does_not_cancel_questions_in_another() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let first = owner::start_yaml(pool, PROJECT, "first", ASK, json!({})).await?;
    let mut first_owner = driver(pool, first, "first-owner").await?;
    drive(&mut first_owner, pool, first).await?;
    assert_eq!(owner::suspensions(pool, PROJECT, first).await?.len(), 1);
    assert!(owner::cancel_execution(pool, PROJECT, first, 0).await?);
    drive(&mut first_owner, pool, first).await?;
    assert!(owner::suspensions(pool, PROJECT, first).await?.is_empty());

    let second = owner::start_yaml(pool, PROJECT, "second", ASK, json!({})).await?;
    drive(&mut first_owner, pool, second).await?;
    let questions = owner::suspensions(pool, PROJECT, second).await?;
    assert_eq!(questions.len(), 1);
    assert_eq!(owner::resume(pool, PROJECT, questions[0].key, json!("yes")).await?, Resumed::Accepted);
    drive(&mut first_owner, pool, second).await?;
    assert_eq!(super::agent_api_support::status(pool, second).await?, "success");
    Ok(())
}

#[tokio::test]
async fn more_than_one_page_of_asks_is_listed_and_unbounded_waits_are_truncated() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ASK, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    sqlx::query("UPDATE flow.step SET firing = firing + 10000 WHERE run_id = $1 AND queue = 'wait'")
        .bind(run)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body)
         SELECT $1, 0, n, 1, r.shard, 'wait', 'safe', $2
         FROM flow.run r, generate_series(1, 300) n WHERE r.run_id = $1",
    )
    .bind(run)
    .bind(super::pack(ASK_BODY))
    .execute(pool)
    .await?;
    let listed = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(listed.len(), 301);
    assert_eq!(listed[0].node, "extra");
    assert_eq!(listed[300].node, "gate");
    assert_eq!(owner::resume_only(pool, PROJECT, run, json!(1)).await?, Resumed::Ambiguous(301));

    sqlx::query("DELETE FROM flow.step WHERE run_id = $1 AND firing < 10000")
        .bind(run)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body)
         SELECT $1, 0, n, 1, r.shard, 'wait', 'safe', $2
         FROM flow.run r, generate_series(1, 4200) n WHERE r.run_id = $1",
    )
    .bind(run)
    .bind(super::pack(SLEEP_BODY))
    .execute(pool)
    .await?;
    assert!(owner::suspensions(pool, PROJECT, run).await.is_err());
    assert_eq!(owner::resume_only(pool, PROJECT, run, json!(1)).await?, Resumed::Truncated);
    Ok(())
}


#[tokio::test]
async fn resume_of_a_step_after_its_run_was_cancelled_is_not_suspended() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ASK, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    let key = owner::suspensions(pool, PROJECT, run).await?[0].key;
    assert!(owner::cancel_execution(pool, PROJECT, run, 0).await?);
    drive(&mut o, pool, run).await?;
    assert_eq!(super::agent_api_support::status(pool, run).await?, "cancelled");
    assert_eq!(owner::resume(pool, PROJECT, key, json!("late")).await?, Resumed::NotSuspended);
    Ok(())
}
