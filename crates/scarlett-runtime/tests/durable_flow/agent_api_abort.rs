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
async fn cancelling_parallel_questions_rejects_late_answers() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    budget(pool).await?;
    let source = "nodes:\n  start: {step: noop, parallel: [first, second]}\n  first: {step: ask, config: {question: first}}\n  second: {step: ask, config: {question: second}}\n";
    let run = owner::start_yaml(pool, PROJECT, "parallel-questions", source, json!({})).await?;
    let mut fleet = Fleet::new(pool, "parallel-owner");
    assert!(fleet.drive(pool, run).await?.is_empty());
    let live = owner::suspensions(pool, PROJECT, run).await?;
    assert_eq!(live.len(), 2);
    let mut names: Vec<_> = live.iter().map(|question| question.node.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["first", "second"]);
    assert!(owner::cancel_execution(pool, PROJECT, run, 0).await?);
    assert!(fleet.drive(pool, run).await?.is_empty());
    assert_eq!(status(pool, run).await?, "cancelled");
    assert!(owner::suspensions(pool, PROJECT, run).await?.is_empty());
    for question in live {
        let verdict = owner::resume(pool, PROJECT, question.key, json!("late")).await?;
        assert!(matches!(verdict, Resumed::Ended(_) | Resumed::NotSuspended));
    }
    Ok(())
}

#[tokio::test]
async fn invalid_process_settings_are_rejected_at_admission() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let invalid = "nodes: {build: {step: process, config: {command: 7}}}";
    let valid = "nodes: {build: {step: process, config: {command: 'printf hello'}}}";
    let invalid_arg = r#"nodes: {build: {step: process, config: {command: printf, args: ["bad\0arg"]}}}"#;
    assert!(scarlett_flow::yaml::load(invalid_arg).is_err());
    assert!(owner::definition(invalid_arg).is_err());
    assert!(owner::preview(invalid_arg).is_err());
    assert!(owner::begin_yaml(pool, PROJECT, "invalid-arg", invalid_arg, json!({}), None).await.is_err());
    assert!(owner::start_yaml(pool, PROJECT, "invalid-arg-start", invalid_arg, json!({})).await.is_err());
     assert!(scarlett_flow::yaml::load(invalid).is_err());
     assert!(owner::definition(invalid).is_err());
     assert!(owner::preview(invalid).is_err());
     assert!(owner::preview_with_diagnostics(invalid).is_err());
     assert!(owner::PreparedCalculation::prepare(invalid.to_owned()).is_err());
     assert!(owner::begin_yaml(pool, PROJECT, "invalid-begin", invalid, json!({}), None).await.is_err());
     assert!(owner::start_yaml_with_id(pool, PROJECT, "invalid-id", invalid, json!({}), None, None).await.is_err());
     assert!(
         owner::start_yaml(pool, PROJECT, "invalid-settings", invalid, json!({}))
            .await
            .is_err()
    );
     assert!(scarlett_flow::yaml::load(valid).is_ok());
     assert!(owner::definition(valid).is_ok());
     assert!(owner::preview(valid).is_ok());
     assert!(owner::preview_with_diagnostics(valid).is_ok());
     assert!(owner::begin_yaml(pool, PROJECT, "valid-begin", valid, json!({}), None).await.is_ok());
     assert!(owner::start_yaml_with_id(pool, PROJECT, "valid-id", valid, json!({}), None, None).await.is_ok());
     assert!(
         owner::start_yaml(pool, PROJECT, "valid-settings", valid, json!({}))
            .await
            .is_ok()
    );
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
