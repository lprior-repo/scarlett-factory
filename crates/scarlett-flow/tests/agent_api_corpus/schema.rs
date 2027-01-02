use crate::harness::*;
use scarlett_flow::engine::RunStatus;
use serde_json::{Value, json};

#[test]
fn explicit_default_expression_fills_a_missing_nested_input_field() -> Res {
    let yaml = r#"
entry: step1
finish: step1
nodes:
  step1:
    step: noop
    config:
      required: "${{ input.required }}"
      nested: "${{ default(input.nested, {value: 1}) }}"
"#;
    let run = Plan::new(yaml).input(json!({"required": "test"})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.output("step1"), Some(&json!({"required": "test", "nested": {"value": 1}})));
    assert_eq!(run.result, Some(json!({"required": "test", "nested": {"value": 1}})));
    Ok(())
}

#[test]
fn explicit_default_expression_fills_a_missing_step_input_field() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: {someValue: "test"}, next: step2}
  step2: {step: noop, config: {result: "${{ default(input.defaultedValue, 'default-value') }}-processed"}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.output("step2"), Some(&json!({"result": "default-value-processed"})));
    Ok(())
}

#[test]
fn step_reads_a_subset_of_the_previous_step_output() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: {value1: "test1", value2: "test2", value3: "test3"}, next: step2}
  step2: {step: noop, config: {result: "${{ input.value1 }}-processed"}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.output("step2"), Some(&json!({"result": "test1-processed"})));
    Ok(())
}

#[test]
fn mapping_after_foreach_sees_every_iteration_output() -> Res {
    let yaml = r#"
entry: map
finish: final
nodes:
  map:
    step: noop
    for_each: {items: "${{ input }}", max_parallel: 3, until: mapStep}
    config: {value: "${{ item.value + 11 }}"}
    next: {to: mapStep, when: "success()"}
  mapStep:
    step: noop
    config:
      values: "${{ pluck(inputs, 'value') }}"
      inputValue: "${{ inputs[0].value.value + inputs[1].value.value + inputs[2].value.value }}"
    next: final
  final: {step: noop, config: {finalValue: "${{ input.inputValue }}"}}
"#;
    let run = Plan::new(yaml).input(json!([{"value": 1}, {"value": 22}, {"value": 333}])).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.count("map#0") + run.count("map#1") + run.count("map#2"), 3);
    assert_eq!(run.output("mapStep").and_then(|v| v.get("values")), Some(&json!([{"value": 12}, {"value": 33}, {"value": 344}])));
    assert_eq!(run.output("mapStep").and_then(|v| v.get("inputValue")), Some(&json!(12 + 33 + 344)));
    assert_eq!(run.result, Some(json!({"finalValue": 389})));
    Ok(())
}

const OBJECT_DEFAULT: &str = r#"
entry: observe
finish: observe
nodes:
  observe:
    step: noop
    config:
      received: "${{ default(input, {count: 5}) }}"
"#;

#[test]
fn omitted_input_takes_the_object_default() -> Res {
    let run = Plan::new(OBJECT_DEFAULT).input(Value::Null).run()?;
    assert_eq!(run.result, Some(json!({"received": {"count": 5}})));
    Ok(())
}

#[test]
fn explicit_input_wins_over_the_object_default() -> Res {
    let run = Plan::new(OBJECT_DEFAULT).input(json!({"count": 2})).run()?;
    assert_eq!(run.result, Some(json!({"received": {"count": 2}})));
    Ok(())
}

#[test]
fn omitted_input_takes_the_scalar_default() -> Res {
    let yaml = r#"
entry: observe
finish: observe
nodes:
  observe: {step: noop, config: {received: "${{ default(input, 7) }}"}}
"#;
    let run = Plan::new(yaml).input(Value::Null).run()?;
    assert_eq!(run.result, Some(json!({"received": 7})));
    Ok(())
}

#[test]
fn explicit_null_input_reaches_the_first_step_as_null() -> Res {
    let yaml = r#"
entry: observe
finish: observe
nodes:
  observe: {step: noop, config: {received: "${{ input }}", wasNull: "${{ input == null }}"}}
"#;
    let run = Plan::new(yaml).input(Value::Null).run()?;
    assert_eq!(run.result, Some(json!({"received": null, "wasNull": true})));
    Ok(())
}
