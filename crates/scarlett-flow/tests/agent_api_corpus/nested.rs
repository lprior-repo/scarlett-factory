use crate::harness::*;
use scarlett_flow::engine::{RunStatus, Status};
use serde_json::json;

const BASIC_PARENT: &str = r#"
entry: step1
finish: nested
nodes:
  step1: {step: noop, config: {value: "step1"}, next: nested}
  nested: {step: workflow, config: {workflow: nestedBasic, input: "${{ input }}"}}
"#;

const BASIC_CHILD: &str = r#"
entry: step2
finish: step3
nodes:
  step2: {step: noop, config: {value: "step2"}, next: step3}
  step3: {step: noop, config: {value: "step3"}}
"#;

#[test]
fn nested_workflow_runs_as_a_step_and_returns_its_last_output() -> Res {
    let run = Plan::new(BASIC_PARENT).input(json!({})).child("nestedBasic", BASIC_CHILD).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.output("step1"), Some(&json!({"value": "step1"})));
    assert_eq!(run.output("nested"), Some(&json!({"value": "step3"})));
    assert_eq!(run.count("step1"), 1);
    assert_eq!(run.children.len(), 1);
    assert_eq!(run.children[0].1.count("step2"), 1);
    assert_eq!(run.children[0].1.count("step3"), 1);
    Ok(())
}

#[test]
fn failing_step_in_a_nested_workflow_fails_the_nested_step_not_the_first() -> Res {
    let parent = r#"
entry: step1
finish: nested
nodes:
  step1: {step: noop, config: {value: "step1"}, next: nested}
  nested: {step: workflow, config: {workflow: failing, input: "${{ input }}"}}
"#;
    let child = r#"
entry: step2
finish: step2
nodes:
  step2: {step: noop, config: {}}
"#;
    let run = Plan::new(parent)
        .input(json!({}))
        .child("failing", child)
        .fault("step2", Fault::Always)
        .detail("step2", "Step execution failed", json!({}))
        .run()?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.status_of("step1"), Some(Status::Success));
    assert_eq!(run.status_of("nested"), Some(Status::Failure));
    assert_eq!(run.children[0].1.messages.get("step2").map(String::as_str), Some("Step execution failed"));
    Ok(())
}

#[test]
fn data_is_passed_from_the_parent_step_into_the_nested_workflow() -> Res {
    let parent = r#"
entry: outer
finish: nested
nodes:
  outer: {step: noop, config: {value: "${{ input.input }}-outer"}, next: nested}
  nested: {step: workflow, config: {workflow: inner, input: "${{ input }}"}}
"#;
    let child = r#"
entry: inner
finish: inner
nodes:
  inner: {step: noop, config: {result: "${{ input.value }}-inner"}}
"#;
    let run = Plan::new(parent).input(json!({"input": "test"})).child("inner", child).run()?;
    assert_eq!(run.output("outer"), Some(&json!({"value": "test-outer"})));
    assert_eq!(run.output("nested"), Some(&json!({"result": "test-outer-inner"})));
    Ok(())
}

#[test]
fn nested_workflow_step_follows_a_preceding_step() -> Res {
    let parent = r#"
entry: stepA
finish: nested
nodes:
  stepA: {step: noop, config: {value: "a"}, next: nested}
  nested: {step: workflow, config: {workflow: inner, input: "${{ input }}"}}
"#;
    let child = r#"
entry: stepB
finish: stepB
nodes:
  stepB: {step: noop, config: {seen: "${{ input.value }}"}}
"#;
    let run = Plan::new(parent).input(json!({})).child("inner", child).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.output("stepA"), Some(&json!({"value": "a"})));
    assert_eq!(run.status_of("nested"), Some(Status::Success));
    assert_eq!(run.output("nested"), Some(&json!({"seen": "a"})));
    Ok(())
}

#[test]
fn three_levels_of_nesting_compose_their_outputs() -> Res {
    let outer = r#"
entry: step1
finish: middle
nodes:
  step1: {step: noop, config: {value: "level1"}, next: middle}
  middle: {step: workflow, config: {workflow: middle, input: "${{ input }}"}}
"#;
    let middle = r#"
entry: step2
finish: inner
nodes:
  step2: {step: noop, config: {value: "${{ input.value }}-level2"}, next: inner}
  inner: {step: workflow, config: {workflow: inner, input: "${{ input }}"}}
"#;
    let inner = r#"
entry: step3
finish: step3
nodes:
  step3: {step: noop, config: {value: "${{ input.value }}-level3"}}
"#;
    let run = Plan::new(outer).input(json!({})).child("middle", middle).child("inner", inner).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.output("step1"), Some(&json!({"value": "level1"})));
    assert_eq!(run.output("middle"), Some(&json!({"value": "level1-level2-level3"})));
    Ok(())
}

#[test]
fn nested_result_is_selected_and_transformed_by_parent_variables() -> Res {
    let parent = r#"
entry: nested
finish: selected
nodes:
  nested: {step: workflow, config: {workflow: inner, input: {value: "${{ input.seed + 2 }}"}}, next: selected}
  selected: {step: noop, config: {answer: "${{ nodes.nested.output.doubled + 1 }}"}}
"#;
    let child = r#"
entry: double
finish: double
nodes:
  double: {step: noop, config: {doubled: "${{ input.value * 2 }}", discarded: true}}
"#;
    let run = Plan::new(parent).input(json!({"seed": 5})).child("inner", child).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.output("nested"), Some(&json!({"doubled": 14, "discarded": true})));
    assert_eq!(run.result, Some(json!({"answer": 15})));
    Ok(())
}

#[test]
fn state_reaches_a_nested_workflow_only_through_explicit_input() -> Res {
    let parent = r#"
entry: seed
finish: nested
nodes:
  seed: {step: noop, config: {set_state: {value: "test-state", otherValue: "other"}}, next: nested}
  nested: {step: workflow, config: {workflow: inner, input: {value: "${{ kv.value }}"}}}
"#;
    let child = r#"
entry: step1
finish: step1
nodes:
  step1: {step: noop, config: {result: "success", value: "${{ input.value }}"}}
"#;
    let run = Plan::new(parent).input(json!({})).child("inner", child).run()?;
    assert_eq!(run.output("nested"), Some(&json!({"result": "success", "value": "test-state"})));
    Ok(())
}

#[test]
fn nested_workflow_result_returns_state_changes_through_its_output_as_a_loop_body() -> Res {
    let parent = r#"
entry: body
finish: final
nodes:
  body:
    step: workflow
    join: any
    budget: {max_firings: 10}
    config: {workflow: inner, input: "${{ input }}"}
    select:
      - when: "output.n < 3"
        to: body
        back: true
      - to: final
  final: {step: noop, config: {log: "${{ input.log }}"}}
"#;
    let child = r#"
entry: body
finish: body
nodes:
  body:
    step: noop
    config:
      n: "${{ input.n + 1 }}"
      log: "${{ concat(default(input.log, []), [concat('body', to_string(input.n + 1))]) }}"
"#;
    let run = Plan::new(parent).input(json!({"n": 0})).child("inner", child).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!({"log": ["body1", "body2", "body3"]})));
    Ok(())
}
