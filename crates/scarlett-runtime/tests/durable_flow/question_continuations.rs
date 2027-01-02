use scarlett_runtime::flow::owner::{self, Resumed};
use serde_json::json;

use super::super::agent_api_support::{PROJECT, Test, budget, drive, owner as driver, result, status};

#[tokio::test]
async fn mapped_input_survives_question_and_owner_recovery() -> Test {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let graph = r#"nodes:
  seed:
    step: noop
    config: {count: 7}
    next: {to: gate, map: '${{ {count: output.count + 5} }}'}
  gate:
    step: ask
    config: {question: '${{ input }}'}
    next: done
  done:
    step: noop
    config: {original: '${{ nodes.seed.output }}', answer: '${{ nodes.gate.output }}'}
"#;
    let run = owner::start_yaml(pool, PROJECT, "mapped-question", graph, json!({})).await?;
    let mut first = driver(pool, run, "first").await?;
    drive(&mut first, pool, run).await?;
    let waiting = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].payload, json!({"question":{"count":12}}));
    drop(first);
    super::super::expire(pool, super::super::agent_api_support::shard_of(pool, run).await?).await?;
    let mut second = driver(pool, run, "second").await?;
    assert_eq!(owner::resume(pool, PROJECT, waiting[0].key, json!({"approved":12})).await?, Resumed::Accepted);
    drive(&mut second, pool, run).await?;
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"original":{"count":7},"answer":{"approved":12}}));
    Ok(())
}

#[tokio::test]
async fn resumed_branch_finishes_without_reexecuting_its_completed_sibling() -> Test {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "branch-status", super::PARALLEL, json!({})).await?;
    let mut owner = driver(pool, run, "owner").await?;
    drive(&mut owner, pool, run).await?;
    let waiting = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(waiting.len(), 2);
    let left = waiting.iter().find(|s| s.node == "left").ok_or("missing left question")?;
    let right = waiting.iter().find(|s| s.node == "right").ok_or("missing right question")?;
    assert_eq!(owner::resume(pool, PROJECT, left.key, json!("L")).await?, Resumed::Accepted);
    assert_eq!(drive(&mut owner, pool, run).await?, ["after_left"]);
    let left_state: String = sqlx::query_scalar("SELECT s.state FROM flow.step s JOIN flow.run r USING (run_id) WHERE s.run_id = $1 AND s.execution = $2 AND s.firing = $3 AND s.attempt = $4 AND r.project_id = $5")
        .bind(run).bind(left.key.execution).bind(left.key.firing).bind(left.key.attempt).bind(PROJECT)
        .fetch_one(pool).await?;
    assert_eq!(left_state, "done");
    assert_eq!(status(pool, run).await?, "running");
    assert_eq!(owner::resume(pool, PROJECT, right.key, json!("R")).await?, Resumed::Accepted);
    assert_eq!(drive(&mut owner, pool, run).await?, ["after_right"]);
    assert_eq!(status(pool, run).await?, "success");
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    let unfinished: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.step s JOIN flow.run r USING (run_id) WHERE s.run_id = $1 AND s.state <> 'done' AND r.project_id = $2")
        .bind(run).bind(PROJECT).fetch_one(pool).await?;
    assert_eq!(unfinished, 0);
    Ok(())
}
