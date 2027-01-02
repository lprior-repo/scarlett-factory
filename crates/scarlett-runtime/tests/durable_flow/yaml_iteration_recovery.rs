use scarlett_runtime::flow::{
    owner::{self, Resumed},
    steps::Worker,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::agent_api_support::{PROJECT, Test, drive, lapse, owner as driver, result, status};

fn recovery_worker(pool: &PgPool) -> Worker {
    Worker {
        pool: pool.clone(),
        machine: PROJECT.to_owned(),
        owner: "iteration-recovery-worker".to_owned(),
        model: None,
        judge: None,
        publish: None,
        remote: None,
    }
}

fn repeat_source(condition: &str, max: u32) -> String {
    format!("version: scarlett/v1\nname: bounded\nsteps:\n  - id: again\n    repeat:\n      initial: '0'\n      value: 'acc + 1'\n      {condition}\n      max_iterations: {max}\n      output: out\n  - id: done\n    finish: {{result: out}}\n")
}

async fn count_body(pool: &PgPool, run: Uuid) -> Result<usize, Box<dyn std::error::Error>> {
    let report = owner::inspect(pool, PROJECT, run).await?;
    let outcomes = report["outcomes"].as_array().ok_or("missing outcomes")?;
    Ok(outcomes.iter().filter(|value| value["node"] == "again__body").count())
}

async fn repeat_after_takeover(condition: &str, max: u32, succeeds: bool) -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = repeat_source(condition, max);
    let run = owner::start_yaml(pool, PROJECT, "repeat-recovery", &source, json!({})).await?;
    let mut first = driver(pool, run, "repeat-first").await?;
    let mut before = 0;
    for _ in 0..100 {
        first.tick().await?;
        before = count_body(pool, run).await?;
        if before > 0 { break; }
    }
    assert!(before > 0 && before < max as usize, "takeover must interrupt iteration: {before}");
    assert_eq!(status(pool, run).await?, "running");
    drop(first);
    lapse(pool).await?;
    let mut second = driver(pool, run, "repeat-second").await?;
    let worker = recovery_worker(pool);
    for _ in 0..200 {
        second.tick().await?;
        worker.tick("local_lease").await?;
        if status(pool, run).await? != "running" { break; }
    }
    assert_eq!(status(pool, run).await?, if succeeds { "success" } else { "failed" });
    assert_eq!(count_body(pool, run).await?, max as usize);
    if succeeds { assert_eq!(result(pool, run).await?, json!(max)); }
    Ok(())
}

#[tokio::test]
async fn repeat_until_and_while_keep_their_limits_across_owner_takeover() -> Test {
    for condition in ["until: 'acc >= 12'", "while: 'acc < 12'"] {
        repeat_after_takeover(condition, 12, true).await?;
        repeat_after_takeover(condition, 11, false).await?;
    }
    Ok(())
}

const EACH: &str = r#"version: scarlett/v1
name: each
steps:
  - id: each
    for_each:
      items: 'params.items'
      max_items: 4
      concurrency: 2
      step: ask
      config: {question: '${{ item }}', label: '${{ index }}'}
      output: out
  - id: done
    finish: {result: out}
"#;

#[tokio::test]
async fn each_recovers_inflight_items_without_exceeding_its_limit() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "each-recovery", EACH, json!({"params":{"items":["a","b","c","d"]}})).await?;
    let mut first = driver(pool, run, "each-first").await?;
    drive(&mut first, pool, run).await?;
    let pending = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(pending.len(), 2);
    let mut indices = Vec::new();
    let first_item = &pending[0];
    let index = first_item.payload["label"].as_u64().ok_or("missing index")?;
    assert_eq!(first_item.payload["question"], ["a", "b", "c", "d"][index as usize]);
    assert_eq!(owner::resume(pool, PROJECT, first_item.key, json!(index)).await?, Resumed::Accepted);
    indices.push(index);
    drop(first);
    lapse(pool).await?;
    let mut second = driver(pool, run, "each-second").await?;
    let worker = recovery_worker(pool);
    for _ in 0..200 {
        second.tick().await?;
        worker.tick("local_lease").await?;
        let pending = owner::suspensions(pool, PROJECT, run).await?;
        assert!(pending.len() <= 2);
        if status(pool, run).await? != "running" { break; }
        for item in pending {
            let index = item.payload["label"].as_u64().ok_or("missing index")?;
            assert_eq!(item.payload["question"], ["a", "b", "c", "d"][index as usize]);
            assert_eq!(owner::resume(pool, PROJECT, item.key, json!(index)).await?, Resumed::Accepted);
            indices.push(index);
        }
    }
    indices.sort_unstable();
    assert_eq!(indices, [0, 1, 2, 3]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!([0, 1, 2, 3]));
    Ok(())
}

#[tokio::test]
async fn each_rejects_an_over_limit_input_after_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "each-over-limit", EACH, json!({"params":{"items":[1,2,3,4,5]}})).await?;
    let first = driver(pool, run, "limit-first").await?;
    drop(first);
    lapse(pool).await?;
    let mut second = driver(pool, run, "limit-second").await?;
    for _ in 0..100 {
        second.tick().await?;
        if status(pool, run).await? != "running" { break; }
    }
    assert_eq!(status(pool, run).await?, "failed");
    let report: Value = owner::inspect(pool, PROJECT, run).await?;
    let outcomes = report["outcomes"].as_array().ok_or("missing outcomes")?;
    assert!(outcomes.iter().all(|value| value["node"] != "each__body"));
    Ok(())
}
