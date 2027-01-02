use scarlett_runtime::flow::owner::{self, Resumed};
use serde_json::json;

use super::agent_api_support::{PROJECT, Test, budget, drive, owner as driver};

const ASK: &str = "nodes: {gate: {step: ask, config: {question: 'approve?'}}}\n";
const SLEEP_BODY: &str = r#"{"kind":"sleep","node":"pause","config":{},"inputs":[],"generation":0,"scope":0,"workspace":null}"#;

#[tokio::test]
async fn many_timer_waits_do_not_hide_the_question() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ASK, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    sqlx::query("UPDATE flow.step SET firing = firing + 1000 WHERE run_id = $1 AND queue = 'wait'")
        .bind(run)
        .execute(pool)
        .await?;
    let body = super::pack(SLEEP_BODY);
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, repeat, body)
         SELECT $1, 0, n, 1, r.shard, 'wait', 'safe', $2
         FROM flow.run r, generate_series(1, 300) n WHERE r.run_id = $1",
    )
    .bind(run)
    .bind(body)
    .execute(pool)
    .await?;
    let live = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].node, "gate");
    assert_eq!(owner::resume_only(pool, PROJECT, run, json!("yes")).await?, Resumed::Accepted);
    Ok(())
}

#[tokio::test]
async fn resume_only_and_resume_agree_on_engine_version() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", ASK, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    let key = owner::suspensions(pool, PROJECT, run).await?[0].key;
    sqlx::query("ALTER TABLE flow.run DROP CONSTRAINT run_shard_version_fk")
        .execute(pool)
        .await?;
    sqlx::query("UPDATE flow.run SET engine_version = 2 WHERE run_id = $1")
        .bind(run)
        .execute(pool)
        .await?;
    assert_eq!(owner::resume(pool, PROJECT, key, json!(1)).await?, Resumed::Missing);
    assert_eq!(owner::resume_only(pool, PROJECT, run, json!(1)).await?, Resumed::Missing);
    Ok(())
}
