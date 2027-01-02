
use scarlett_runtime::flow::owner::{self, Resumed};
use serde_json::json;

#[path = "question_continuations.rs"]
mod question_continuations;

use super::agent_api_support::{
    PROJECT, Test, budget, drive, log_fingerprint, owner as driver, result, status,
};

const SERIAL: &str = r#"nodes:
  step1:
    step: model
    config: {prompt: one, input: '${{ input }}'}
    next: gate
  gate:
    step: ask
    config: {question: 'approve?'}
    next: step2
  step2:
    step: model
    config: {prompt: two, input: '${{ nodes.gate.output }}'}
"#;

const PARALLEL: &str = r#"nodes:
  start:
    step: noop
    parallel: [left, right]
  left:
    step: ask
    config: {question: left}
    next: after_left
  right:
    step: ask
    config: {question: right}
    next: after_right
  after_left:
    step: model
    config: {prompt: l, input: '${{ nodes.left.output }}'}
    next: joined
  after_right:
    step: model
    config: {prompt: r, input: '${{ nodes.right.output }}'}
    next: joined
  joined:
    step: noop
    join: all
    config: {left: '${{ nodes.after_left.output }}', right: '${{ nodes.after_right.output }}'}
"#;

#[tokio::test]
async fn automatic_answer_closes_question_and_reaches_next_step() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "nodes:\n  gate: {step: ask, config: {question: 'approve?', auto_answer: true, default: approved}, next: step2}\n  step2: {step: model, config: {prompt: two, input: '${{ nodes.gate.output }}'}}\n";
    let run = owner::start_yaml(pool, PROJECT, "automatic-answer", source, json!({})).await?;
    let mut o = driver(pool, run, "automatic-owner").await?;
    assert_eq!(drive(&mut o, pool, run).await?, ["step2"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"node": "step2", "saw": "approved"}));
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    let state: String = sqlx::query_scalar("SELECT state FROM flow.step WHERE run_id=$1 AND queue='wait'")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(state, "done");
    Ok(())
}

#[tokio::test]
async fn suspend_then_resume_delivers_data_to_next_step() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", SERIAL, json!({"n": 5})).await?;
    let mut o = driver(pool, run, "o1").await?;
    assert_eq!(drive(&mut o, pool, run).await?, ["step1"]);
    assert_eq!(status(pool, run).await?, "running");
    let live = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].node, "gate");
    assert_eq!(live[0].payload, json!({"question": "approve?"}));

    let before = log_fingerprint(pool, run).await?;
    let verdict = owner::resume(pool, PROJECT, live[0].key, json!({"ok": true, "n": [1, 2]})).await?;
    assert_eq!(verdict, Resumed::Accepted);
    let state: String = sqlx::query_scalar("SELECT state FROM flow.step WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4")
        .bind(run).bind(live[0].key.execution).bind(live[0].key.firing).bind(live[0].key.attempt)
        .fetch_one(pool).await?;
    assert_eq!(state, "done");
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    assert_eq!(drive(&mut o, pool, run).await?, ["step2"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"node": "step2", "saw": {"ok": true, "n": [1, 2]}}));
    let after = log_fingerprint(pool, run).await?;
    assert_eq!(after[..before.len() - 1], before[..before.len() - 1]);
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    let same = owner::compare_run(pool, PROJECT, run, None, SERIAL).await?;
    assert_eq!(same["matched"], true);
    Ok(())
}

#[tokio::test]
async fn downstream_retry_preserves_resumed_data() -> Test {
    use scarlett_flow::engine::{Outcome, Status};
    use scarlett_runtime::flow::{steps::{Job, results}, store::steps};

    let source = r#"nodes:
  gate:
    step: ask
    config: {question: approve}
    next: work
  work:
    step: model
    config: {prompt: proceed, input: '${{ nodes.gate.output }}'}
    retry: {attempts: 2, delay: 1ms, factor: 1}
"#;
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "resume-retry", source, json!({})).await?;
    let mut driver = driver(pool, run, "resume-retry-owner").await?;
    assert!(drive(&mut driver, pool, run).await?.is_empty());
    let waiting = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(waiting.len(), 1);
    let data = json!({"approved": true, "values": [3, 7]});
    assert_eq!(owner::resume(pool, PROJECT, waiting[0].key, data.clone()).await?, Resumed::Accepted);
    let mut seen = Vec::new();
    for _ in 0..200 {
        driver.tick().await?;
        while let Some(claim) = steps::claim(pool, "model", PROJECT, "resume-retry-worker", 30_000).await? {
            let job: Job = serde_json::from_str(&claim.body)?;
            seen.push(job.config["input"].clone());
            let output = if seen.len() == 1 {
                Outcome::new(Status::Failure, json!({"error": "temporary"}))
            } else {
                Outcome::new(Status::Success, job.config["input"].clone())
            };
            steps::complete(pool, &claim, &results::finish(claim.key, output)?).await?;
        }
        sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='retry' AND EXISTS (SELECT 1 FROM flow.run WHERE run_id=$1 AND project_id=$2)")
            .bind(run).bind(PROJECT).execute(pool).await?;
        if status(pool, run).await? != "running" { break; }
    }
    assert_eq!(seen, vec![data.clone(), data.clone()]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, data);
    Ok(())
}

#[tokio::test]
async fn resume_verdicts_are_typed_and_idempotent() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", SERIAL, json!({"n": 1})).await?;
    let mut o = driver(pool, run, "o1").await?;
    drive(&mut o, pool, run).await?;
    let key = owner::suspensions(pool, PROJECT, run).await?[0].key;

    assert_eq!(owner::resume(pool, "other", key, json!(1)).await?, Resumed::Missing);
    let mut unknown = key;
    unknown.run_id = uuid::Uuid::new_v4();
    assert_eq!(owner::resume(pool, PROJECT, unknown, json!(1)).await?, Resumed::Missing);
    let mut stale = key;
    stale.execution = 3;
    assert_eq!(owner::resume(pool, PROJECT, stale, json!(1)).await?, Resumed::Stale);
    let mut model = key;
    model.firing = 1;
    model.attempt = 1;
    assert_eq!(owner::resume(pool, PROJECT, model, json!(1)).await?, Resumed::NotSuspended);
    assert!(owner::resume(pool, PROJECT, key, json!("x".repeat(300_000))).await.is_err());

    assert_eq!(owner::resume(pool, PROJECT, key, json!("first")).await?, Resumed::Accepted);
    assert_eq!(owner::resume(pool, PROJECT, key, json!("first")).await?, Resumed::Duplicate);
    assert_eq!(owner::resume(pool, PROJECT, key, json!("second")).await?, Resumed::Conflict);
    drive(&mut o, pool, run).await?;
    assert_eq!(result(pool, run).await?, json!({"node": "step2", "saw": "first"}));
    assert_eq!(owner::resume(pool, PROJECT, key, json!("first")).await?, Resumed::Duplicate);
    assert_eq!(owner::resume(pool, PROJECT, key, json!("second")).await?, Resumed::Conflict);
    Ok(())
}

#[tokio::test]
async fn parallel_suspensions_resume_one_at_a_time() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", PARALLEL, json!({})).await?;
    let mut o = driver(pool, run, "o1").await?;
    assert!(drive(&mut o, pool, run).await?.is_empty());
    let live = owner::suspensions(pool, PROJECT, run).await?;
    let nodes: Vec<_> = live.iter().map(|s| s.node.as_str()).collect();
    assert_eq!(nodes, ["left", "right"]);
    assert_eq!(owner::resume_only(pool, PROJECT, run, json!(0)).await?, Resumed::Ambiguous(2));

    assert_eq!(owner::resume(pool, PROJECT, live[0].key, json!("L")).await?, Resumed::Accepted);
    assert_eq!(drive(&mut o, pool, run).await?, ["after_left"]);
    assert_eq!(status(pool, run).await?, "running");
    let rest = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].node, "right");
    assert_eq!(rest[0].key, live[1].key);

    assert_eq!(owner::resume(pool, PROJECT, rest[0].key, json!("R")).await?, Resumed::Accepted);
    assert_eq!(drive(&mut o, pool, run).await?, ["after_right"]);
    assert_eq!(status(pool, run).await?, "success");
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    assert_eq!(result(pool, run).await?, json!({"left":{"node":"after_left","saw":"L"},"right":{"node":"after_right","saw":"R"}}));
    assert_eq!(
        owner::resume_only(pool, PROJECT, run, json!(1)).await?,
        Resumed::Ended("success".into())
    );
    let same = owner::compare_run(pool, PROJECT, run, None, PARALLEL).await?;
    assert_eq!(same["matched"], true);
    Ok(())
}

#[tokio::test]
async fn owner_crash_after_accepted_resume_recovers_once() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", SERIAL, json!({"n": 2})).await?;
    let mut first = driver(pool, run, "o1").await?;
    drive(&mut first, pool, run).await?;
    let key = owner::suspensions(pool, PROJECT, run).await?[0].key;
    assert_eq!(owner::resume(pool, PROJECT, key, json!({"a": 1})).await?, Resumed::Accepted);
    drop(first);
    super::expire(pool, super::agent_api_support::shard_of(pool, run).await?).await?;
    let mut second = driver(pool, run, "o2").await?;
    assert_eq!(drive(&mut second, pool, run).await?, ["step2"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(result(pool, run).await?, json!({"node": "step2", "saw": {"a": 1}}));
    let executed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue = 'model'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(executed, 2);
    Ok(())
}
