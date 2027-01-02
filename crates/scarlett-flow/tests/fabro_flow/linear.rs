use crate::harness::{Reply, Script, TestResult, run};
use scarlett_flow::engine::{RunStatus, Status};
use serde_json::json;

const PIPELINE: &str = r#"name: command-pipeline
finish: done
nodes:
  step1:
    step: noop
    config: "${{ 'hello-from-step1' }}"
    next: step2
  step2:
    step: noop
    config: "${{ nodes.step1.output + '-step2' }}"
    next: done
  done:
    step: noop
    config: "${{ nodes.step2.output }}"
"#;

#[test]
fn pipeline_threads_each_step_output_into_the_next() -> TestResult {
    let run = run(PIPELINE, &Script::new())?;
    assert_eq!(run.output("done")?, json!("hello-from-step1-step2"));
    assert_eq!(run.order()?, ["step1", "step2", "done"]);
    assert_eq!(run.run_status()?, RunStatus::Success);
    assert!(run.errors()?.is_empty());
    Ok(())
}

const BRANCH: &str = r#"name: conditional-branching
finish: done
nodes:
  cmd:
    run: "true"
    select:
      - when: ${{ status == 'success' }}
        to: passed
      - to: failed
  passed: {step: noop, config: "${{ 'branch-passed' }}", next: done}
  failed: {step: noop, config: "${{ 'branch-failed' }}", next: done}
  done: {step: noop, join: any}
"#;

#[test]
fn success_condition_selects_passed_branch_only() -> TestResult {
    let run = run(BRANCH, &Script::new())?;
    assert_eq!(run.output("passed")?, json!("branch-passed"));
    assert_eq!(run.order()?, ["cmd", "passed", "done"]);
    assert!(!run.ran("failed")?);
    Ok(())
}

const BRANCH_EITHER: &str = r#"name: conditional-branching-either
finish: done
nodes:
  cmd:
    run: "false"
    select:
      - when: ${{ status == 'success' }}
        to: passed
      - to: failed
  passed: {step: noop, config: "${{ 'branch-passed' }}", next: done}
  failed: {step: noop, config: "${{ 'branch-failed' }}", next: done}
  done: {step: noop, join: any}
"#;

#[test]
fn failed_command_falls_through_to_the_unconditional_arm() -> TestResult {
    let script = Script::new().node("cmd", vec![Reply::status(Status::Failure)]);
    let run = run(BRANCH_EITHER, &script)?;
    assert_eq!(run.order()?, ["cmd", "failed", "done"]);
    assert_eq!(run.output("failed")?, json!("branch-failed"));
    assert!(!run.ran("passed")?);
    Ok(())
}
