use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::{
    owner::{self, Resumed},
    steps::{Job, results},
    store::steps,
};
use serde_json::json;

use super::agent_api_support::{Fleet, PROJECT, Test, budget, result, status};

const CHAIN: &str = r#"nodes:
  step1:
    step: model
    config: {prompt: one, input: '${{ params.n }}'}
    next: step2
  step2:
    step: model
    config: {prompt: two, input: '${{ nodes.step1.output }}'}
    next: step3
  step3:
    step: model
    config: {prompt: three, input: '${{ nodes.step2.output }}'}
"#;

const SUSPENDING: &str = r#"nodes:
  step1:
    step: model
    config: {prompt: one, input: '${{ params.n }}'}
    next: step2
  step2:
    step: ask
    config: {question: 'waiting for approval'}
    next: step3
  step3:
    step: model
    config: {prompt: three, input: '${{ nodes.step2.output }}'}
"#;

const REASON_FIELD: &str = "nodes: {step2: {step: ask, config: {question: q, reason: 'waiting for approval'}}}\n";

#[tokio::test]
async fn step_that_aborts_its_own_run_ends_the_run_cancelled() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", CHAIN, json!({"params": {"n": 1}})).await?;
    let mut fleet = Fleet::new(pool, "o1");
    let mut ran = Vec::new();
    for _ in 0..60 {
        fleet.tick(pool).await?;
        while let Some(claim) = steps::claim(pool, "model", "agent_api", "w", 30_000).await? {
            let job: Job = serde_json::from_str(&claim.body)?;
            ran.push(job.node.clone());
            if job.node == "step2" {
                assert!(owner::cancel_execution(pool, PROJECT, run, claim.key.execution).await?);
            }
            let out = Outcome::new(Status::Success, json!({"node": job.node}));
            steps::complete(pool, &claim, &results::finish(claim.key, out)?).await?;
        }
        if status(pool, run).await? != "running" {
            break;
        }
    }
    assert_eq!(ran, ["step1", "step2"]);
    assert_eq!(status(pool, run).await?, "cancelled");
    let same = owner::compare_run(pool, PROJECT, run, None, CHAIN).await?;
    assert_eq!(same["matched"], true);
    Ok(())
}

#[tokio::test]
async fn suspended_run_can_be_cancelled_and_not_resumed() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", SUSPENDING, json!({"params": {"n": 1}})).await?;
    let mut fleet = Fleet::new(pool, "o1");
    assert_eq!(fleet.drive(pool, run).await?, ["step1"]);
    let live = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].node, "step2");
    assert_eq!(live[0].payload, json!({"question": "waiting for approval"}));

    assert!(owner::cancel_execution(pool, PROJECT, run, 0).await?);
    assert!(!owner::cancel_execution(pool, PROJECT, run, 0).await?);
    assert!(fleet.drive(pool, run).await?.is_empty());
    assert_eq!(status(pool, run).await?, "cancelled");
    let verdict = owner::resume(pool, PROJECT, live[0].key, json!("late")).await?;
    assert!(matches!(verdict, Resumed::Ended(_) | Resumed::NotSuspended));
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    let same = owner::compare_run(pool, PROJECT, run, None, SUSPENDING).await?;
    assert_eq!(same["matched"], true);
    Ok(())
}

#[tokio::test]
async fn unsupported_suspend_payload_field_is_rejected_at_admission() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let started = owner::start_yaml(pool, PROJECT, "k", REASON_FIELD, json!({})).await;
    assert!(started.is_err());
    Ok(())
}

#[tokio::test]
async fn nested_success_and_plain_runs_complete_with_computed_output() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "k", CHAIN, json!({"params": {"n": 5}})).await?;
    let mut fleet = Fleet::new(pool, "o1");
    assert_eq!(fleet.drive(pool, run).await?, ["step1", "step2", "step3"]);
    assert_eq!(status(pool, run).await?, "success");
    assert_eq!(
        result(pool, run).await?,
        json!({"node": "step3", "saw": {"node": "step2", "saw": {"node": "step1", "saw": 5}}})
    );
    Ok(())
}
