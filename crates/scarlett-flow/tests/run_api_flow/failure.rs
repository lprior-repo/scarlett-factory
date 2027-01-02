use crate::harness::{Reply, Script, TestResult, run};
use scarlett_flow::engine::{RunStatus, Status};
use serde_json::json;

const LINEAR: &str = r#"name: stop-on-failure
finish: done
nodes:
  plan: {step: noop, config: "${{ 'planned' }}", next: implement}
  implement: {run: ./implement.sh, next: verify}
  verify: {run: ./verify.sh, next: done}
  done: {step: noop}
"#;

#[test]
fn route_policy_follows_the_unconditional_edge_after_a_failure() -> TestResult {
    let script = Script::new().node("implement", vec![Reply::status(Status::Failure)]);
    let run = run(LINEAR, &script)?;
    assert_eq!(run.order()?, ["plan", "implement", "verify", "done"]);
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn exit_policy_stops_at_the_failed_node() -> TestResult {
    let source = LINEAR.replace(
        "implement: {run: ./implement.sh, next: verify}",
        "implement: {run: ./implement.sh, select: [{when: \"${{ status == 'success' }}\", to: verify}]}",
    );
    let script = Script::new().node("implement", vec![Reply::status(Status::Failure)]);
    let run = run(&source, &script)?;
    assert_eq!(run.order()?, ["plan", "implement"]);
    assert_eq!(run.run_status()?, RunStatus::Failed);
    let (status, restart, never_ran) = run.last()?.finish.clone().ok_or("no finish")?;
    assert_eq!((status, restart), (RunStatus::Failed, None));
    assert_eq!(never_ran, ["verify", "done"]);
    Ok(())
}

#[test]
fn explicit_failure_edge_recovers_the_run() -> TestResult {
    let source = LINEAR.replace(
        "implement: {run: ./implement.sh, next: verify}",
        "implement: {run: ./implement.sh, select: [{when: \"${{ status == 'failure' }}\", to: repair}, {to: verify}]}\n  repair: {step: noop, config: \"${{ 'repaired' }}\", next: done}",
    ).replace("done: {step: noop}", "done: {step: noop, join: any}");
    let script = Script::new().node("implement", vec![Reply::status(Status::Failure)]);
    let run = run(&source, &script)?;
    assert_eq!(run.order()?, ["plan", "implement", "repair", "done"]);
    assert_eq!(run.output("repair")?, json!("repaired"));
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn checkpoint_failure_stops_even_a_tolerated_failure_route() -> TestResult {
    let source = LINEAR.replace(
        "implement: {run: ./implement.sh, next: verify}",
        "implement: {run: ./implement.sh, tolerates_failure: true, next: verify}",
    );
    let script = Script::new().node("implement", vec![Reply::class(Status::Failure, "checkpoint")]);
    let run = run(&source, &script)?;
    assert_eq!(run.order()?, ["plan", "implement"]);
    assert_eq!(run.run_status()?, RunStatus::Failed);
    assert!(!run.ran("verify")?);
    assert!(!run.ran("done")?);
    Ok(())
}

#[test]
fn checkpoint_failure_prevents_publication() -> TestResult {
    let source = r#"name: publish-checkpoint
finish: publish
nodes:
  work: {run: ./work.sh, next: publish}
  publish: {step: publish, config: {branch: release}}
"#;
    let failed = Script::new().node("work", vec![Reply::class(Status::Failure, "checkpoint")]);
    let failed_run = run(source, &failed)?;
    assert_eq!(failed_run.run_status()?, RunStatus::Failed);
    assert_eq!(failed_run.order()?, ["work"]);
    assert!(!failed_run.ran("publish")?);
    assert!(failed_run.errors()?.contains(&scarlett_flow::engine::ErrorKind::WorkspaceCheckpoint));
    let successful = run(source, &Script::new())?;
    assert_eq!(successful.run_status()?, RunStatus::Success);
    assert!(successful.ran("publish")?);
    Ok(())
}

#[test]
fn failed_work_does_not_publish_but_successful_work_does() -> TestResult {
    let source = r#"name: publish-result
finish: publish
nodes:
  work: {run: ./work.sh, next: publish}
  publish: {step: publish, config: {branch: release}}
"#;
    for status in [Status::Failure, Status::TimedOut] {
        let script = Script::new().node("work", vec![Reply::status(status)]);
        let failed = run(source, &script)?;
        assert_eq!(failed.run_status()?, RunStatus::Failed);
        assert!(!failed.ran("publish")?);
    }
    let successful = run(source, &Script::new())?;
    assert_eq!(successful.run_status()?, RunStatus::Success);
    assert!(successful.ran("publish")?);
    Ok(())
}

#[test]
fn tolerated_failure_does_not_block_the_run() -> TestResult {
    let source = LINEAR.replace(
        "implement: {run: ./implement.sh, next: verify}",
        "implement: {run: ./implement.sh, tolerates_failure: true, next: verify}",
    );
    let script = Script::new().node("implement", vec![Reply::status(Status::Failure)]);
    let run = run(&source, &script)?;
    assert_eq!(run.order()?, ["plan", "implement", "verify", "done"]);
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn a_timed_out_step_routes_to_the_timeout_handler() -> TestResult {
    let source = r#"name: stall
finish: done
nodes:
  work:
    run: ./hang.sh
    budget: {timeout: 5m}
    select:
      - when: ${{ status == 'timed_out' }}
        to: stalled
      - to: done
  stalled: {step: noop, config: "${{ 'run.stalled' }}", next: done}
  done: {step: noop, join: any}
"#;
    let script = Script::new().node("work", vec![Reply::status(Status::TimedOut)]);
    let run = run(source, &script)?;
    assert_eq!(run.order()?, ["work", "stalled", "done"]);
    assert_eq!(run.output("stalled")?, json!("run.stalled"));
    Ok(())
}

#[test]
fn cancellation_ends_the_run_and_reports_unstarted_nodes() -> TestResult {
    let script = Script::new().cancel_after(2);
    let run = run(LINEAR, &script)?;
    assert_eq!(run.run_status()?, RunStatus::Cancelled);
    assert!(!run.ran("done")?);
    assert!(run.last()?.state.finished());
    Ok(())
}
