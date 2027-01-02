use crate::harness::*;
use scarlett_flow::engine::{RunStatus, Status};
use serde_json::json;

fn retried(attempts: u32) -> String {
    format!(
        r#"
entry: step1
nodes:
  step1: {{step: noop, config: {{result: "success"}}, next: step2}}
  step2:
    step: noop
    retry: {{attempts: {attempts}, delay: 10ms, factor: 1}}
    config: {{}}
"#
    )
}

#[test]
fn step_without_retry_config_runs_once_and_fails() -> Res {
    let run = Plan::new(&retried(1))
        .input(json!({}))
        .fault("step2", Fault::Always)
        .detail("step2", "Step failed", json!({}))
        .run()?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.output("step1"), Some(&json!({"result": "success"})));
    assert_eq!(run.status_of("step2"), Some(Status::Failure));
    assert_eq!(run.messages.get("step2").map(String::as_str), Some("Step failed"));
    assert_eq!(run.count("step1"), 1);
    assert_eq!(run.count("step2"), 1);
    assert!(run.retry_delays.is_empty());
    Ok(())
}

#[test]
fn five_retries_means_six_executions_with_the_configured_delay() -> Res {
    let run = Plan::new(&retried(6))
        .input(json!({}))
        .fault("step2", Fault::Always)
        .detail("step2", "Step failed", json!({}))
        .run()?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.count("step1"), 1);
    assert_eq!(run.count("step2"), 6);
    assert_eq!(run.retry_delays, vec![10, 10, 10, 10, 10]);
    assert_eq!(run.status_of("step2"), Some(Status::Failure));
    assert_eq!(run.messages.get("step2").map(String::as_str), Some("Step failed"));
    Ok(())
}

#[test]
fn step_level_retry_settings_apply_per_step_and_a_succeeding_step_runs_once() -> Res {
    let yaml = r#"
entry: step1
nodes:
  step1: {step: noop, config: {result: "success"}, retry: {attempts: 6, delay: 10ms, factor: 1}, next: step2}
  step2: {step: noop, config: {}, retry: {attempts: 6, delay: 10ms, factor: 1}}
"#;
    let run = Plan::new(yaml)
        .input(json!({}))
        .fault("step2", Fault::Always)
        .detail("step2", "Step failed", json!({}))
        .run()?;
    assert_eq!(run.count("step1"), 1);
    assert_eq!(run.count("step2"), 6);
    assert_eq!(run.status, RunStatus::Failed);
    Ok(())
}
