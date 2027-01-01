use crate::harness::*;
use scarlett_flow::engine::RunStatus;
use serde_json::json;

const IF_THEN_ELSE: &str = r#"
entry: start
finish: done
nodes:
  start:
    step: noop
    config: {newValue: "${{ default(input.startValue, 0) + 1 }}"}
    select:
      - when: "output.newValue < 5"
        to: finalIf
      - when: "output.newValue >= 5"
        to: elseBranch
  finalIf:
    step: noop
    config: {finalValue: "${{ nodes.start.output.newValue + default(nodes.other.output.other, 0) }}"}
    next: done
  elseBranch: {step: workflow, config: {workflow: else, input: "${{ input }}"}, next: done}
  other: {step: noop}
  done: {step: noop, join: any, config: "${{ input }}"}
"#;

const ELSE_CHILD: &str = r#"
entry: other
finish: finalElse
nodes:
  other: {step: noop, config: {newValue: "${{ input.newValue }}", other: 26}, next: finalElse}
  finalElse: {step: noop, config: {finalValue: "${{ input.newValue + input.other }}"}}
"#;

#[test]
fn if_then_branch_runs_only_the_if_arm() -> Res {
    let run = Plan::new(IF_THEN_ELSE).input(json!({"startValue": 1})).child("else", ELSE_CHILD).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.count("start"), 1);
    assert_eq!(run.count("finalIf"), 1);
    assert!(!run.ran("elseBranch"));
    assert!(run.children.is_empty());
    assert_eq!(run.output("start"), Some(&json!({"newValue": 2})));
    assert_eq!(run.output("finalIf"), Some(&json!({"finalValue": 2})));
    Ok(())
}

#[test]
fn else_branch_runs_the_nested_workflow_and_not_the_if_arm() -> Res {
    let run = Plan::new(IF_THEN_ELSE).input(json!({"startValue": 6})).child("else", ELSE_CHILD).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.output("start"), Some(&json!({"newValue": 7})));
    assert!(!run.ran("finalIf"));
    assert_eq!(run.output("elseBranch"), Some(&json!({"finalValue": 26 + 6 + 1})));
    assert_eq!(run.children.len(), 1);
    assert_eq!(run.children[0].1.count("other"), 1);
    assert_eq!(run.children[0].1.count("finalElse"), 1);
    Ok(())
}

const THREE_WAY: &str = r#"
entry: check
finish: done
nodes:
  check:
    step: noop
    config: {category: "${{ input.value }}"}
    select:
      - when: "output.category < 33"
        to: low
      - when: "output.category >= 33 && output.category < 66"
        to: medium
      - when: "output.category >= 66"
        to: high
  low: {step: noop, config: {result: "low"}, next: done}
  medium: {step: noop, config: {result: "medium"}, next: done}
  high: {step: noop, config: {result: "high"}, next: done}
  done: {step: noop, join: any, config: "${{ input }}"}
"#;

fn three_way(value: u32) -> Res<Report> {
    Plan::new(THREE_WAY).input(json!({"value": value})).run()
}

#[test]
fn three_way_branching_low_path() -> Res {
    let run = three_way(10)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.order(), vec!["check", "low", "done"]);
    assert_eq!(run.output("low"), Some(&json!({"result": "low"})));
    Ok(())
}

#[test]
fn three_way_branching_medium_path() -> Res {
    let run = three_way(50)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.order(), vec!["check", "medium", "done"]);
    assert_eq!(run.output("medium"), Some(&json!({"result": "medium"})));
    Ok(())
}

#[test]
fn three_way_branching_high_path() -> Res {
    let run = three_way(80)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.order(), vec!["check", "high", "done"]);
    assert_eq!(run.output("high"), Some(&json!({"result": "high"})));
    Ok(())
}

const DATA_PASSING: &str = r#"
entry: initial
finish: done
nodes:
  initial:
    step: noop
    config: {processedValue: "${{ input.rawValue * 2 }}", flag: "${{ input.rawValue > 50 }}"}
    select:
      - when: "output.flag == true"
        to: truePath
      - when: "output.flag == false"
        to: falsePath
  truePath:
    step: noop
    config: {final: "processed: ${{ input.processedValue }}, flag: ${{ input.flag }}"}
    next: done
  falsePath: {step: noop, config: {final: "small: ${{ input.processedValue }}"}, next: done}
  done: {step: noop, join: any, config: "${{ input }}"}
"#;

#[test]
fn selected_branch_receives_the_previous_step_output_true_path() -> Res {
    let run = Plan::new(DATA_PASSING).input(json!({"rawValue": 100})).run()?;
    assert_eq!(run.output("initial"), Some(&json!({"processedValue": 200, "flag": true})));
    assert_eq!(run.output("truePath"), Some(&json!({"final": "processed: 200, flag: true"})));
    assert!(!run.ran("falsePath"));
    Ok(())
}

#[test]
fn selected_branch_receives_the_previous_step_output_false_path() -> Res {
    let run = Plan::new(DATA_PASSING).input(json!({"rawValue": 25})).run()?;
    assert_eq!(run.output("initial"), Some(&json!({"processedValue": 50, "flag": false})));
    assert_eq!(run.output("falsePath"), Some(&json!({"final": "small: 50"})));
    assert!(!run.ran("truePath"));
    Ok(())
}

const NESTED_TOP: &str = r#"
entry: first
finish: last
nodes:
  first:
    step: noop
    config: {success: true}
    select:
      - when: "false"
        to: wfA
      - when: "true"
        to: wfB
  wfA: {step: workflow, config: {workflow: wfA, input: "${{ input }}"}, next: last}
  wfB: {step: workflow, config: {workflow: wfB, input: "${{ input }}"}, next: last}
  last: {step: noop, join: any, config: {success: true}}
"#;

const WF_A: &str = r#"
entry: start
finish: final
nodes:
  start: {step: noop, config: {newValue: 1}, next: other}
  other: {step: noop, config: {newValue: 1, other: 26}, next: final}
  final: {step: noop, config: {finalValue: 27}}
"#;

const WF_B: &str = r#"
entry: start
finish: final
nodes:
  start:
    step: noop
    config: {newValue: "${{ default(input.startValue, 0) + 1 }}"}
    select:
      - when: "true"
        to: c
      - when: "false"
        to: d
  c: {step: workflow, config: {workflow: c, input: "${{ input }}"}, next: mapResults}
  d: {step: workflow, config: {workflow: d, input: "${{ input }}"}, next: mapResults}
  mapResults:
    step: noop
    join: any
    config: {newValue: "${{ nodes.start.output.newValue }}", other: 0}
    next: final
  final: {step: noop, config: {finalValue: "${{ nodes.start.output.newValue + input.other }}"}}
"#;

const WF_C: &str = r#"
entry: other
finish: other
nodes:
  other: {step: noop, config: {newValue: 0, other: 26}}
"#;

#[test]
fn nested_else_and_if_branch_run_only_the_selected_workflows() -> Res {
    let run = Plan::new(NESTED_TOP)
        .input(json!({}))
        .child("wfA", WF_A)
        .child("wfB", WF_B)
        .child("c", WF_C)
        .child("d", WF_C)
        .run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.output("first"), Some(&json!({"success": true})));
    assert_eq!(run.output("last"), Some(&json!({"success": true})));
    assert_eq!(run.output("wfB"), Some(&json!({"finalValue": 1})));
    assert!(!run.ran("wfA"));
    let names: Vec<&str> = run.children.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, vec!["c", "wfB"]);
    Ok(())
}
