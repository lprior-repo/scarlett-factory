use crate::harness::{Reply, Script, TestResult, run, run_with};
use scarlett_flow::engine::{RunStatus, Status};
use serde_json::json;

const REVIEW: &str = r#"name: parallel-review
finish: merge
nodes:
  fork:
    step: noop
    parallel: [security, style, perf]
  security: {step: noop, config: "${{ 1 }}", next: merge}
  style: {step: noop, config: "${{ 20 }}", next: merge}
  perf: {step: noop, config: "${{ 300 }}", next: merge}
  merge:
    step: noop
    join: all
    config: "${{ nodes.security.output + nodes.style.output + nodes.perf.output }}"
"#;

#[test]
fn join_waits_for_every_branch_and_combines_their_outputs() -> TestResult {
    let run = run(REVIEW, &Script::new())?;
    assert_eq!(run.output("merge")?, json!(321));
    let order = run.order()?;
    assert_eq!(order.first(), Some(&"fork"));
    assert_eq!(order.last(), Some(&"merge"));
    let mut middle = order[1..4].to_vec();
    middle.sort_unstable();
    assert_eq!(middle, ["perf", "security", "style"]);
    assert_eq!(order.len(), 5);
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn quorum_join_fires_once_after_the_second_branch() -> TestResult {
    let source = REVIEW.replace("join: all", "join: {quorum: 2}").replace(
        "${{ nodes.security.output + nodes.style.output + nodes.perf.output }}",
        "${{ len(inputs) }}",
    );
    let run = run(&source, &Script::new())?;
    assert_eq!(run.output("merge")?, json!(2));
    assert_eq!(
        run.order()?.iter().filter(|name| **name == "merge").count(),
        1
    );
    Ok(())
}

const TOLERANT: &str = r#"name: parallel-mixed
finish: report
nodes:
  fork:
    step: noop
    parallel: [good, bad]
  good: {step: noop, config: "${{ 'ok' }}", next: report}
  bad: {run: ./bad.sh, tolerates_failure: true, next: report}
  report:
    step: noop
    join: all
    config: "${{ status }}"
"#;

#[test]
fn a_tolerated_branch_failure_lets_the_join_continue() -> TestResult {
    let script = Script::new().node("bad", vec![Reply::status(Status::Failure)]);
    let run = run(TOLERANT, &script)?;
    assert!(run.ran("report")?);
    assert_eq!(run.status_of("bad")?, Some(Status::Failure));
    assert_eq!(run.status_of("good")?, Some(Status::Success));
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn a_failed_branch_without_a_failure_edge_fails_the_run() -> TestResult {
    let source = TOLERANT.replace(
        "bad: {run: ./bad.sh, tolerates_failure: true, next: report}",
        "bad: {run: ./bad.sh, select: [{when: \"${{ status == 'success' }}\", to: report}]}",
    );
    let script = Script::new().node("bad", vec![Reply::status(Status::Failure)]);
    let run = run(&source, &script)?;
    assert_eq!(run.run_status()?, RunStatus::Failed);
    assert!(!run.ran("report")?);
    Ok(())
}

const FOR_EACH: &str = r#"name: for-each
finish: total
nodes:
  square:
    step: noop
    for_each: {items: "${{ input.items }}", max_parallel: 2}
    config: "${{ item * item }}"
    next: total
  total: {step: noop, config: "${{ inputs }}"}
"#;

#[test]
fn for_each_runs_one_body_per_item_and_collects_results_in_item_order() -> TestResult {
    let run = run_with(
        FOR_EACH,
        &Script::new(),
        json!({"input": {"items": [2, 3, 4]}}),
    )?;
    assert_eq!(
        run.output("total")?,
        json!([
            {"index": 0, "value": 4},
            {"index": 1, "value": 9},
            {"index": 2, "value": 16},
        ])
    );
    assert_eq!(
        run.order()?
            .iter()
            .filter(|name| name.starts_with("square"))
            .count(),
        3
    );
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}
