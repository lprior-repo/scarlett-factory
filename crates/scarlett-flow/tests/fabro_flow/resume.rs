use crate::harness::{Reply, Script, TestResult, run, run_crashing};
use scarlett_flow::engine::{RunStatus, Status};
use serde_json::json;

const FAILURE_ROUTE: &str = r#"name: failure-route
finish: done
nodes:
  plan: {step: noop, config: "${{ 'planned' }}", next: work}
  work:
    run: ./work.sh
    select:
      - when: ${{ status == 'failure' }}
        to: recover
      - to: verify
  recover: {step: noop, config: "${{ 'recovered' }}", next: done}
  verify: {step: noop, config: "${{ 'verified' }}", next: done}
  done: {step: noop, join: any}
"#;

#[test]
fn a_crash_at_every_record_of_a_failure_route_still_reaches_the_recovery_result() -> TestResult {
    let script = Script::new().node("work", vec![Reply::status(Status::Failure)]);
    let baseline = run(FAILURE_ROUTE, &script)?;
    assert_eq!(baseline.order()?, ["plan", "work", "recover", "done"]);
    let records = baseline.last()?.log.len();
    assert!(records > 8);
    for cut in 1..=records {
        let resumed = run_crashing(FAILURE_ROUTE, &script, cut)?;
        assert_eq!(
            resumed.run_status()?,
            RunStatus::Success,
            "cut {cut} {:?} {:?}",
            resumed.errors()?,
            resumed.order()?
        );
        assert_eq!(resumed.output("plan")?, json!("planned"), "cut {cut}");
        assert_eq!(
            resumed.status_of("work")?,
            Some(Status::Failure),
            "cut {cut}"
        );
        assert_eq!(resumed.output("recover")?, json!("recovered"), "cut {cut}");
        assert!(!resumed.ran("verify")?, "cut {cut}");
    }
    Ok(())
}

#[test]
fn a_crash_at_every_record_of_a_success_route_never_takes_the_failure_edge() -> TestResult {
    let script = Script::new().node("work", vec![Reply::ok(json!("built"))]);
    let baseline = run(FAILURE_ROUTE, &script)?;
    assert_eq!(baseline.order()?, ["plan", "work", "verify", "done"]);
    let records = baseline.last()?.log.len();
    for cut in 1..=records {
        let resumed = run_crashing(FAILURE_ROUTE, &script, cut)?;
        assert_eq!(
            resumed.run_status()?,
            RunStatus::Success,
            "cut {cut} {:?} {:?}",
            resumed.errors()?,
            resumed.order()?
        );
        assert_eq!(resumed.output("work")?, json!("built"), "cut {cut}");
        assert_eq!(resumed.output("verify")?, json!("verified"), "cut {cut}");
        assert!(!resumed.ran("recover")?, "cut {cut}");
    }
    Ok(())
}
