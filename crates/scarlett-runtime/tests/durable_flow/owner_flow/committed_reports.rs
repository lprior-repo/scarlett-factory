use super::{driver, owner, projects, wait_key, PROJECT};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn committed_prefix_is_readable_after_owner_disappears_and_only_new_outcomes_are_added() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-prefix-{}", Uuid::new_v4());
    let source = "nodes:\n  prepare: {step: noop, config: {value: 17}, next: confirm}\n  confirm: {step: ask, config: {question: 'Continue?'}, next: complete}\n  complete: {step: noop, config: {value: 29}}\n";
    let run = owner::start_yaml(pool, &project, "prefix", source, json!({})).await?;
    let (mut first, shard) = driver(pool, run, "prefix-first").await?;
    for _ in 0..16 {
        first.tick().await?;
        if wait_key(pool, run).await.is_ok() { break; }
    }
    let key = wait_key(pool, run).await?;
    let before = owner::inspect(pool, &project, run).await?;
    assert_eq!(before["outcomes"][0]["node"], "prepare");
    assert_eq!(before["outcomes"][0]["output"], json!({"value": 17}));
    assert_eq!(before["outcomes"].as_array().map(Vec::len), Some(1));
    assert!(before.get("result").is_none());
    drop(first);
    assert_eq!(owner::inspect(pool, &project, run).await?, before);
    super::super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run, "prefix-second").await?;
    second.tick().await?;
    assert_eq!(owner::inspect(pool, &project, run).await?, before);
    assert!(owner::answer(pool, &project, key, json!("approved")).await?);
    for _ in 0..16 {
        second.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("success") { break; }
    }
    let after = owner::inspect(pool, &project, run).await?;
    assert_eq!(after["status"], "success");
    assert_eq!(after["result"], json!({"value": 29}));
    let outcomes = after["outcomes"].as_array().ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(outcomes.len(), 3);
    assert_eq!(outcomes[0], before["outcomes"][0]);
    assert_eq!(outcomes[1]["output"], "approved");
    assert_eq!(outcomes[2]["node"], "complete");
    drop(second);
    assert_eq!(owner::inspect(pool, &project, run).await?, after);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn persisted_unstarted_run_is_dispatched_once_after_owner_replacement() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-unstarted-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "unstarted", "nodes: {work: {step: noop, config: {answer: 42}}}", json!({})).await?;
    let (first, shard) = driver(pool, run, "unstarted-first").await?;
    let before = owner::inspect(pool, &project, run).await?;
    assert_eq!(before["next_seq"], 0);
    assert!(before.get("result").is_none());
    drop(first);
    super::super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run, "unstarted-second").await?;
    for _ in 0..8 { second.tick().await?; }
    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["result"], json!({"answer": 42}));
    assert_eq!(report["outcomes"].as_array().map(Vec::len), Some(1));
    let starts = report["timeline"].as_array().ok_or(sqlx::Error::RowNotFound)?.iter()
        .filter_map(|frame| frame["events"].as_array())
        .flatten().filter(|event| event["kind"] == "step_started").count();
    assert_eq!(starts, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn inspection_orders_positioned_checkpoint_before_later_firing_and_keeps_unpositioned_clock() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-ordering-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "ordering", "nodes: {first: {step: noop, next: second}, second: {step: noop}}", json!({})).await?;
    let (mut driver, _) = driver(pool, run, "ordering-owner").await?;
    for _ in 0..16 {
        driver.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("success") { break; }
    }
    sqlx::query("INSERT INTO public.scarlett_api_runs (org, project_id, run_id, request_digest, title) VALUES ('ordering', $1, $2, $3, 'ordering')")
        .bind(&project).bind(run).bind([0_u8; 32].as_slice()).execute(pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_run_stage_checkpoints (org, project_id, run_id, execution, firing, attempt, checkpoint_sha, branch, recorded_at) VALUES ('ordering', $1, $2, 0, 1, 1, 'abcd', 'main', '2100-01-01')")
        .bind(&project).bind(run).execute(pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_run_records (org, project_id, run_id, seq, kind, body, at) VALUES ('ordering', $1, $2, 1, 'run.title', '{\"title\":\"later\"}', '2101-01-01')")
        .bind(&project).bind(run).execute(pool).await?;
    let report = owner::inspect(pool, &project, run).await?;
    let records = report["ordered_records"].as_array().ok_or(sqlx::Error::RowNotFound)?;
    let find = |predicate: &dyn Fn(&serde_json::Value) -> bool| records.iter().position(predicate).ok_or(sqlx::Error::RowNotFound);
    let finish = find(&|r| r["event"]["kind"] == "finished" && r["event"]["firing"] == 1)?;
    let checkpoint = find(&|r| r["record"]["kind"] == "checkpoint")?;
    let later = find(&|r| r["event"]["kind"] == "step_started" && r["event"]["firing"] == 2)?;
    let unpositioned = find(&|r| r["record"]["kind"] == "run.title")?;
    assert!(finish < checkpoint && checkpoint < later && later < unpositioned);
    Ok(())
}
