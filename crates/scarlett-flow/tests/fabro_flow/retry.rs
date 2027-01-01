use crate::harness::{Reply, Script, TestResult, run};
use scarlett_flow::engine::{RunStatus, Status};
use serde_json::json;

fn policy(attempts: u32, delay: &str, factor: u32, extra: &str) -> String {
    format!(
        r#"name: retry
finish: done
nodes:
  work:
    run: ./work.sh
    retry: {{attempts: {attempts}, delay: {delay}, factor: {factor}, max: 60s, jitter: false, {extra}}}
    select:
      - when: ${{{{ status == 'failure' }}}}
        to: recover
      - to: done
  recover: {{step: noop, config: "${{{{ 'recovered' }}}}", next: done}}
  done: {{step: noop, join: any}}
"#
    )
}

fn failures(count: usize) -> Vec<Reply> {
    let mut replies = vec![Reply::class(Status::Failure, "transient_infra"); count];
    replies.push(Reply::ok(json!("finally")));
    replies
}

fn delays(run: &crate::harness::Run) -> Result<Vec<u64>, Box<dyn std::error::Error>> {
    Ok(run
        .last()?
        .retries
        .iter()
        .map(|(_, _, delay)| *delay)
        .collect())
}

#[test]
fn standard_policy_backs_off_200ms_doubling_over_five_attempts() -> TestResult {
    let source = policy(
        5,
        "200ms",
        2,
        "classes: [transient_infra], on_failure: false",
    );
    let run = run(&source, &Script::new().node("work", failures(4)))?;
    assert_eq!(delays(&run)?, [200, 400, 800, 1_600]);
    assert_eq!(run.attempts_of("work")?, Some(5));
    assert_eq!(run.output("work")?, json!("finally"));
    assert!(!run.ran("recover")?);
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn patient_policy_waits_2s_then_6s() -> TestResult {
    let source = policy(3, "2s", 3, "classes: [transient_infra], on_failure: false");
    let run = run(&source, &Script::new().node("work", failures(2)))?;
    assert_eq!(delays(&run)?, [2_000, 6_000]);
    assert_eq!(run.attempts_of("work")?, Some(3));
    Ok(())
}

#[test]
fn linear_policy_keeps_a_constant_500ms_delay() -> TestResult {
    let source = policy(
        3,
        "500ms",
        1,
        "classes: [transient_infra], on_failure: false",
    );
    let run = run(&source, &Script::new().node("work", failures(2)))?;
    assert_eq!(delays(&run)?, [500, 500]);
    Ok(())
}

#[test]
fn delays_are_capped_at_sixty_seconds() -> TestResult {
    let source = policy(5, "30s", 3, "classes: [transient_infra], on_failure: false");
    let run = run(&source, &Script::new().node("work", failures(4)))?;
    assert_eq!(delays(&run)?, [30_000, 60_000, 60_000, 60_000]);
    Ok(())
}

#[test]
fn deterministic_failures_are_not_retried() -> TestResult {
    let source = policy(
        5,
        "200ms",
        2,
        "classes: [transient_infra], on_failure: false",
    );
    let script = Script::new().node("work", vec![Reply::class(Status::Failure, "deterministic")]);
    let run = run(&source, &script)?;
    assert!(delays(&run)?.is_empty());
    assert_eq!(run.attempts_of("work")?, Some(1));
    assert_eq!(run.status_of("work")?, Some(Status::Failure));
    assert_eq!(run.order()?, ["work", "recover", "done"]);
    Ok(())
}

#[test]
fn exhausted_retries_fail_the_node_and_take_the_failure_edge() -> TestResult {
    let source = policy(3, "1s", 2, "classes: [transient_infra], on_failure: false");
    let script = Script::new().node(
        "work",
        vec![Reply::class(Status::Failure, "transient_infra")],
    );
    let run = run(&source, &script)?;
    assert_eq!(delays(&run)?, [1_000, 2_000]);
    assert_eq!(run.attempts_of("work")?, Some(3));
    assert_eq!(run.status_of("work")?, Some(Status::Failure));
    assert_eq!(run.output("recover")?, json!("recovered"));
    Ok(())
}

#[test]
fn allow_partial_promotes_an_exhausted_retryable_failure() -> TestResult {
    let source = policy(
        3,
        "1s",
        2,
        "classes: [transient_infra], on_failure: false, accept_partial: true",
    );
    let script = Script::new().node(
        "work",
        vec![Reply::class(Status::Failure, "transient_infra")],
    );
    let run = run(&source, &script)?;
    assert_eq!(run.status_of("work")?, Some(Status::PartialSuccess));
    assert!(
        !run.ran("recover")?,
        "partial success must not take the failure edge"
    );
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn allow_partial_leaves_non_retryable_failures_failed() -> TestResult {
    let source = policy(
        3,
        "1s",
        2,
        "classes: [transient_infra], on_failure: false, accept_partial: true",
    );
    let script = Script::new().node("work", vec![Reply::class(Status::Failure, "deterministic")]);
    let run = run(&source, &script)?;
    assert_eq!(run.status_of("work")?, Some(Status::Failure));
    assert!(run.ran("recover")?);
    Ok(())
}

#[test]
fn retry_exhaustion_replays_identically_after_a_timeout_class_failure() -> TestResult {
    let source = policy(2, "1s", 2, "on_timeout: true, on_failure: false");
    let script = Script::new().node("work", vec![Reply::status(Status::TimedOut)]);
    let run = run(&source, &script)?;
    assert_eq!(delays(&run)?, [1_000]);
    assert_eq!(run.status_of("work")?, Some(Status::TimedOut));
    Ok(())
}
