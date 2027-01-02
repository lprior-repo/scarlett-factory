use crate::harness::{Reply, Script, TestResult, run};
use scarlett_flow::engine::{RunStatus, Status};
use serde_json::json;

const GATE: &str = r#"name: human-gate
finish: done
nodes:
  draft: {step: noop, config: "${{ 'draft-1' }}", next: approve}
  approve:
    step: ask
    config: {question: "Approve the draft?"}
    select:
      - when: ${{ status == 'success' && output == 'approve' }}
        to: ship
      - when: ${{ status == 'success' && output == 'revise' }}
        to: revise
      - when: ${{ status != 'success' }}
        to: manual_review
  ship: {step: noop, config: "${{ 'shipped' }}", next: done}
  revise: {step: noop, config: "${{ 'revised' }}", next: done}
  manual_review: {step: noop, config: "${{ 'manual' }}", next: done}
  done: {step: noop, join: any}
"#;

fn answer(reply: Reply) -> Script {
    Script::new().node("approve", vec![reply])
}

#[test]
fn approve_selects_ship_and_no_other_branch() -> TestResult {
    let run = run(GATE, &answer(Reply::ok(json!("approve"))))?;
    assert_eq!(run.order()?, ["draft", "approve", "ship", "done"]);
    assert_eq!(run.output("ship")?, json!("shipped"));
    assert_eq!(run.run_status()?, RunStatus::Success);
    Ok(())
}

#[test]
fn revise_selects_the_revision_branch() -> TestResult {
    let run = run(GATE, &answer(Reply::ok(json!("revise"))))?;
    assert_eq!(run.order()?, ["draft", "approve", "revise", "done"]);
    Ok(())
}

#[test]
fn an_unanswered_gate_takes_the_explicit_failure_path_not_approval() -> TestResult {
    for status in [Status::Failure, Status::TimedOut, Status::Cancelled] {
        let run = run(GATE, &answer(Reply::status(status)))?;
        assert_eq!(
            run.order()?,
            ["draft", "approve", "manual_review", "done"],
            "{status:?}"
        );
        assert!(!run.ran("ship")?);
    }
    Ok(())
}

#[test]
fn an_unanswered_gate_without_a_failure_edge_stops_the_run() -> TestResult {
    let source = GATE
        .replace(
            "      - when: ${{ status != 'success' }}\n        to: manual_review\n",
            "",
        )
        .replace(
            "  manual_review: {step: noop, config: \"${{ 'manual' }}\", next: done}\n",
            "",
        );
    let run = run(&source, &answer(Reply::status(Status::TimedOut)))?;
    assert_eq!(run.run_status()?, RunStatus::Failed);
    assert_eq!(run.order()?, ["draft", "approve"]);
    Ok(())
}

#[test]
fn an_unrecognised_answer_never_selects_a_branch() -> TestResult {
    let run = run(GATE, &answer(Reply::ok(json!("maybe"))))?;
    assert_eq!(run.run_status()?, RunStatus::Failed);
    assert!(!run.ran("ship")? && !run.ran("revise")? && !run.ran("manual_review")?);
    Ok(())
}

#[test]
fn revise_loop_asks_again_until_approved() -> TestResult {
    let source = r#"name: revise-loop
finish: done
nodes:
  draft: {step: noop, join: any, budget: {max_firings: 4}, config: "${{ 'draft-' + generation }}", next: approve}
  approve:
    step: ask
    config: {question: "Approve?"}
    budget: {max_firings: 4}
    select:
      - when: ${{ output == 'approve' }}
        to: done
      - to: draft
        back: true
  done: {step: noop}
"#;
    let script = Script::new().node(
        "approve",
        vec![
            Reply::ok(json!("revise")),
            Reply::ok(json!("revise")),
            Reply::ok(json!("approve")),
        ],
    );
    let run = run(source, &script)?;
    assert_eq!(
        run.order()?,
        [
            "draft", "approve", "draft", "approve", "draft", "approve", "done"
        ]
    );
    assert_eq!(run.output("draft")?, json!("draft-2"));
    Ok(())
}
