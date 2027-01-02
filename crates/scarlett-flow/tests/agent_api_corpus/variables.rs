use crate::harness::*;
use scarlett_flow::engine::RunStatus;
use serde_json::json;

const CHAIN: &str = r#"
entry: step1
finish: step2
nodes:
  step1:
    step: noop
    config: {nested: {value: "step1-data"}, str: "step1-data"}
    next: step2
  step2:
    step: noop
    config:
      previousValue: "${{ nodes.step1.output.nested.value }}"
      result: "success"
      input: "${{ input.str }}"
"#;

#[test]
fn map_previous_step_path() -> Res {
    let r = Plan::new(CHAIN).input(json!({})).run()?;
    assert_eq!(r.status, RunStatus::Success);
    assert_eq!(
        r.result,
        Some(json!({"previousValue": "step1-data", "result": "success", "input": "step1-data"}))
    );
    Ok(())
}

#[test]
fn non_object_output_flows() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: "${{ 'step1-data' }}", next: step2}
  step2: {step: noop, config: {result: "success", input: "${{ input }}"}}
"#;
    let r = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(r.output("step1"), Some(&json!("step1-data")));
    assert_eq!(r.result, Some(json!({"result": "success", "input": "step1-data"})));
    Ok(())
}

#[test]
fn array_output_flows() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: "${{ [{str: 'step1-data'}] }}", next: step2}
  step2: {step: noop, config: {result: "success", input: "${{ input }}"}}
"#;
    let r = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(r.output("step1"), Some(&json!([{"str": "step1-data"}])));
    assert_eq!(
        r.result,
        Some(json!({"result": "success", "input": [{"str": "step1-data"}]}))
    );
    Ok(())
}

#[test]
fn constant_map() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: {}, next: step2}
  step2:
    step: noop
    config: {candidates: [], iteration: 0, result: "none", second: 0}
"#;
    let r = Plan::new(yaml).input(json!({"cool": "test-input"})).run()?;
    assert_eq!(r.result, Some(json!({"candidates": [], "iteration": 0, "result": "none", "second": 0})));
    Ok(())
}

#[test]
fn dynamic_map_from_step_output() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: {result: "success"}, next: step2}
  step2:
    step: noop
    config:
      candidates: [{name: "${{ input.result }}"}, {name: "hello"}]
      iteration: 0
      result: "${{ input.result }}, hello"
      second: 0
"#;
    let r = Plan::new(yaml).input(json!({"cool": "test-input"})).run()?;
    assert_eq!(r.result.as_ref().and_then(|v| v.get("result")), Some(&json!("success, hello")));
    assert_eq!(r.result.as_ref().and_then(|v| v.get("second")), Some(&json!(0)));
    Ok(())
}

#[test]
fn custom_step_identifier_maps_a_complete_scalar_result() -> Res {
    let yaml = r#"
entry: custom_step
finish: mapped
nodes:
  custom_step: {step: noop, config: "${{ 41 }}", next: mapped}
  mapped: {step: noop, config: {whole: "${{ nodes.custom_step.output }}", incremented: "${{ nodes.custom_step.output + 1 }}"}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!({"whole": 41, "incremented": 42})));
    Ok(())
}

#[test]
fn template_namespaces_and_edges() -> Res {
    let yaml = r#"
entry: a
finish: m
nodes:
  a: {step: noop, config: {x: "A", city: "Helsinki", temp: 22}, next: b}
  b: {step: noop, config: {deep: "deep"}, next: m}
  m:
    step: noop
    config:
      summary: "${{ nodes.a.output.city }} is ${{ nodes.a.output.temp }}°C"
      ref: "pulled=${{ nodes.b.output.deep }}"
      adjacent: "${{ nodes.a.output.x }}${{ nodes.a.output.x }}"
      at_start: "${{ nodes.a.output.x }} suffix"
      at_end: "prefix ${{ nodes.a.output.x }}"
      stray: "$5 then ${{ nodes.a.output.x }}"
      literal: "literal-only"
      empty: ""
      multiline: "line1=${{ nodes.a.output.x }}\nline2=B"
"#;
    let r = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(r.status, RunStatus::Success);
    assert_eq!(
        r.result,
        Some(json!({
            "summary": "Helsinki is 22°C",
            "ref": "pulled=deep",
            "adjacent": "AA",
            "at_start": "A suffix",
            "at_end": "prefix A",
            "stray": "$5 then A",
            "literal": "literal-only",
            "empty": "",
            "multiline": "line1=A\nline2=B"
        }))
    );
    Ok(())
}
