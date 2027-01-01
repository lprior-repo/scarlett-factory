use crate::harness::{Reply, Script, TestResult, run};
use scarlett_flow::engine::{RunStatus, Status};
use serde_json::json;

const PARENT: &str = r#"name: parent
finish: report
nodes:
  plan: {step: noop, config: "${{ 'planned' }}", next: review}
  review:
    step: workflow
    config:
      workflow: |
        nodes:
          verdict: {step: noop}
    select:
      - when: ${{ status == 'success' }}
        to: report
      - to: recover
  recover: {step: noop, config: "${{ 'recovered' }}", next: report}
  report: {step: noop, join: any, config: "${{ input }}"}
"#;

#[test]
fn a_successful_child_result_is_the_input_of_the_next_step() -> TestResult {
    let script = Script::new().node("review", vec![Reply::ok(json!("reviewed"))]);
    let run = run(PARENT, &script)?;
    assert_eq!(run.order()?, ["plan", "review", "report"]);
    assert_eq!(run.output("review")?, json!("reviewed"));
    assert_eq!(run.output("report")?, json!("reviewed"));
    assert!(!run.ran("recover")?);
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn a_failed_child_takes_the_failure_edge_and_not_the_success_edge() -> TestResult {
    let script = Script::new().node("review", vec![Reply::status(Status::Failure)]);
    let run = run(PARENT, &script)?;
    assert_eq!(run.order()?, ["plan", "review", "recover", "report"]);
    assert_eq!(run.status_of("review")?, Some(Status::Failure));
    assert_eq!(run.output("recover")?, json!("recovered"));
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}
