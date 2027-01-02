use crate::harness::*;
use scarlett_flow::engine::RunStatus;
use serde_json::json;

fn counter_loop(body: &str, condition: &str) -> String {
    format!(
        r#"
entry: increment
finish: final
nodes:
  increment:
    {body}
    join: any
    budget: {{max_firings: 20}}
    select:
      - when: "{condition}"
        to: increment
        back: true
      - to: final
  final: {{step: noop, config: {{finalValue: "${{{{ input.value }}}}"}}}}
"#
    )
}

const INCREMENT: &str = r#"step: noop
    config: {value: "${{ input.value + 1 }}"}"#;

const INCREMENT_CHILD: &str = r#"
entry: increment
finish: increment
nodes:
  increment: {step: noop, config: {value: "${{ input.value + 1 }}"}}
"#;

const NESTED_INCREMENT: &str = r#"step: workflow
    config: {workflow: inner, input: "${{ input }}"}"#;

#[test]
fn until_loop_runs_until_the_value_reaches_twelve() -> Res {
    let run = Plan::new(&counter_loop(INCREMENT, "output.value < 12")).input(json!({"target": 10, "value": 0})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!({"finalValue": 12})));
    assert_eq!(run.output("increment"), Some(&json!({"value": 12})));
    assert_eq!(run.count("increment"), 12);
    Ok(())
}

#[test]
fn nested_until_loop_runs_the_child_workflow_each_iteration() -> Res {
    let run = Plan::new(&counter_loop(NESTED_INCREMENT, "output.value < 12"))
        .input(json!({"target": 10, "value": 0}))
        .child("inner", INCREMENT_CHILD)
        .run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!({"finalValue": 12})));
    assert_eq!(run.output("increment"), Some(&json!({"value": 12})));
    assert_eq!(run.children.len(), 12);
    Ok(())
}

#[test]
fn while_loop_keeps_going_while_the_value_is_below_twelve() -> Res {
    let run = Plan::new(&counter_loop(INCREMENT, "output.value < 12")).input(json!({"target": 10, "value": 0})).run()?;
    assert_eq!(run.result, Some(json!({"finalValue": 12})));
    assert_eq!(run.count("increment"), 12);
    Ok(())
}

#[test]
fn nested_while_loop_runs_the_child_workflow_while_below_twelve() -> Res {
    let run = Plan::new(&counter_loop(NESTED_INCREMENT, "output.value < 12"))
        .input(json!({"target": 10, "value": 0}))
        .child("inner", INCREMENT_CHILD)
        .run()?;
    assert_eq!(run.result, Some(json!({"finalValue": 12})));
    assert_eq!(run.output("increment"), Some(&json!({"value": 12})));
    Ok(())
}

#[test]
fn while_loop_body_runs_once_even_when_the_condition_is_already_false() -> Res {
    let yaml = r#"
entry: step1
finish: step1
nodes:
  step1:
    step: noop
    join: any
    budget: {max_firings: 20}
    config: {count: "${{ input.count + 1 }}"}
    select:
      - when: "output.count < 10"
        to: step1
        back: true
"#;
    let run = Plan::new(yaml).input(json!({"count": 10})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.count("step1"), 1);
    assert_eq!(run.output("step1"), Some(&json!({"count": 11})));
    Ok(())
}

#[test]
fn loop_accumulates_data_across_iterations() -> Res {
    let yaml = r#"
entry: accumulate
finish: accumulate
nodes:
  accumulate:
    step: noop
    join: any
    budget: {max_firings: 20}
    config:
      items: "${{ concat(default(input.items, []), [concat('item-', to_string(len(default(input.items, [])) + 1))]) }}"
      count: "${{ default(input.count, 0) + 1 }}"
    select:
      - when: "output.count < 3"
        to: accumulate
        back: true
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!({"items": ["item-1", "item-2", "item-3"], "count": 3})));
    Ok(())
}

#[test]
fn loop_condition_that_errors_fails_the_run_after_the_body_ran() -> Res {
    let yaml = r#"
entry: charge
finish: charge
nodes:
  charge:
    step: noop
    join: any
    budget: {max_firings: 20}
    config: {count: "${{ input.count + 1 }}"}
    select:
      - when: "output.count / 0 > 1"
        to: charge
        back: true
"#;
    let run = Plan::new(yaml).input(json!({"count": 0})).run()?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.count("charge"), 1);
    assert_eq!(run.errors, 1);
    Ok(())
}

#[test]
fn multiple_steps_keep_their_own_run_counts_in_a_loop() -> Res {
    let yaml = r#"
entry: prepare
finish: final
nodes:
  prepare: {step: noop, config: {value: 0}, next: increment}
  increment:
    step: noop
    config: {value: "${{ input.value + 1 }}"}
    join: any
    budget: {max_firings: 20}
    select:
      - when: "output.value < 3"
        to: increment
        back: true
      - to: final
  final: {step: noop, config: {finalValue: "${{ input.value }}"}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.count("prepare"), 1);
    assert_eq!(run.count("increment"), 3);
    assert_eq!(run.count("final"), 1);
    assert_eq!(run.result, Some(json!({"finalValue": 3})));
    Ok(())
}
