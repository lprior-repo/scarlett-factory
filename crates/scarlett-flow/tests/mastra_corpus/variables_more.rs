use crate::harness::*;
use scarlett_flow::engine::RunStatus;
use serde_json::json;

#[test]
fn trigger_data_reaches_the_first_step_and_both_steps_succeed() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: {result: "success", seen: "${{ input.inputData }}"}, next: step2}
  step2: {step: noop, config: {result: "success"}}
"#;
    let run = Plan::new(yaml).input(json!({"inputData": "test-input"})).run()?;
    assert_eq!(run.output("step1"), Some(&json!({"result": "success", "seen": "test-input"})));
    assert_eq!(run.output("step2"), Some(&json!({"result": "success"})));
    Ok(())
}

#[test]
fn step_results_are_readable_by_name_and_a_step_that_did_not_run_reads_null() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1:
    step: noop
    config: {value: "step1-result"}
    select:
      - when: "output.value == 'never'"
        to: nonExecuted
      - to: step2
  nonExecuted: {step: noop, config: {}, next: step2}
  step2:
    step: noop
    join: any
    config:
      value: "step2-result"
      byName: "${{ nodes.step1.output }}"
      notRun: "${{ nodes.nonExecuted.output }}"
"#;
    let run = Plan::new(yaml).input(json!({"inputValue": "test-input"})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(
        run.result,
        Some(json!({"value": "step2-result", "byName": {"value": "step1-result"}, "notRun": null}))
    );
    assert!(!run.ran("nonExecuted"));
    Ok(())
}

#[test]
fn branch_condition_reads_an_earlier_step_result() -> Res {
    let yaml = r#"
entry: step1
nodes:
  step1: {step: noop, config: {v: "x"}, next: gate}
  gate:
    step: noop
    config: {}
    select:
      - when: "nodes.step1.output.v == 'x'"
        to: yes-step
      - when: "nodes.step1.output.v != 'x'"
        to: no-step
  yes-step: {step: noop, config: {taken: "yes"}}
  no-step: {step: noop, config: {taken: "no"}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.output("yes-step"), Some(&json!({"taken": "yes"})));
    assert!(!run.ran("no-step"));
    Ok(())
}

#[test]
fn loop_conditions_see_the_latest_iteration_result() -> Res {
    let yaml = r#"
entry: incrementA
finish: incrementB
nodes:
  incrementA:
    step: noop
    join: any
    budget: {max_firings: 20}
    config: {count: "${{ input.count + 1 }}"}
    select:
      - when: "nodes.incrementA.output.count < 3"
        to: incrementA
        back: true
      - to: incrementB
  incrementB:
    step: noop
    join: any
    budget: {max_firings: 20}
    config: {count: "${{ input.count + 1 }}"}
    select:
      - when: "nodes.incrementB.output.count < 6"
        to: incrementB
        back: true
"#;
    let run = Plan::new(yaml).input(json!({"count": 0})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.output("incrementA"), Some(&json!({"count": 3})));
    assert_eq!(run.output("incrementB"), Some(&json!({"count": 6})));
    Ok(())
}

#[test]
fn map_expression_reads_steps_by_name() -> Res {
    let yaml = r#"
entry: step1
finish: mapping
nodes:
  step1: {step: noop, config: {v: "from-step1"}, next: step2}
  step2: {step: noop, config: {v: "from-step2"}, next: mapping}
  mapping: {step: noop, config: {byRef: "${{ nodes.step1.output.v }}", byId: "${{ nodes.step2.output.v }}"}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.result, Some(json!({"byRef": "from-step1", "byId": "from-step2"})));
    Ok(())
}

#[test]
fn state_read_before_and_after_a_write_by_a_later_step() -> Res {
    let yaml = r#"
entry: seed
finish: read-step
nodes:
  seed: {step: noop, config: {set_state: {a: 1, b: "x"}}, next: write-step}
  write-step: {step: noop, config: {before: "${{ kv }}", set_state: {a: 2}}, next: read-step}
  read-step: {step: noop, config: "${{ kv }}"}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.output("write-step"), Some(&json!({"before": {"a": 1, "b": "x"}})));
    assert_eq!(run.result, Some(json!({"a": 2, "b": "x"})));
    Ok(())
}

#[test]
fn state_drives_loop_predicates_and_branch_conditions() -> Res {
    let yaml = r#"
entry: seed
finish: yes-step
nodes:
  seed: {step: noop, config: {set_state: {limit: 3, route: "yes"}, count: "${{ input.count }}"}, next: body}
  body:
    step: noop
    join: any
    budget: {max_firings: 20}
    config: {count: "${{ input.count + 1 }}"}
    select:
      - when: "output.count < kv.limit"
        to: body
        back: true
      - when: "kv.route == 'yes'"
        to: yes-step
      - when: "kv.route == 'no'"
        to: no-step
  yes-step: {step: noop, config: {taken: "yes", count: "${{ input.count }}"}}
  no-step: {step: noop, config: {taken: "no"}}
"#;
    let run = Plan::new(yaml).input(json!({"count": 0})).run()?;
    assert_eq!(run.result, Some(json!({"taken": "yes", "count": 3})));
    assert!(!run.ran("no-step"));
    Ok(())
}

#[test]
fn original_run_input_is_readable_by_a_later_step() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: {unrelated: true}, next: step2}
  step2: {step: noop, config: {result: "${{ run.input.cool }}"}}
"#;
    let run = Plan::new(yaml).input(json!({"cool": "test-input"})).run()?;
    assert_eq!(run.result, Some(json!({"result": "test-input"})));
    Ok(())
}

#[test]
fn dynamic_mapping_combines_trigger_data_and_step_result() -> Res {
    let yaml = r#"
entry: step1
finish: final
nodes:
  step1: {step: noop, config: {result: "success"}, next: mapping}
  mapping:
    step: noop
    config: {test: "${{ run.input.cool }}", test2: "Hello ${{ input.result }}"}
    next: step2
  step2: {step: noop, config: {result: "${{ input.test }}", second: "${{ input.test2 }}"}, next: final}
  final: {step: noop, config: {result: "${{ input.result }}", second: "${{ nodes.step1.output.result }}"}}
"#;
    let run = Plan::new(yaml).input(json!({"cool": "test-input"})).run()?;
    assert_eq!(run.output("mapping"), Some(&json!({"test": "test-input", "test2": "Hello success"})));
    assert_eq!(run.output("step2"), Some(&json!({"result": "test-input", "second": "Hello success"})));
    assert_eq!(run.result, Some(json!({"result": "test-input", "second": "success"})));
    Ok(())
}

#[test]
fn template_renders_null_as_empty_and_objects_as_json() -> Res {
    let yaml = r#"
entry: step1
finish: mapping
nodes:
  step1: {step: noop, config: {a: "x", b: null, obj: {a: 1, b: 2}, list: [{name: "first"}]}, next: mapping}
  mapping:
    step: noop
    config:
      s: "a=${{ input.a }} b=[${{ input.b }}]"
      bad: "${{ input.obj }}"
      mixed: "obj=${{ input.obj }}"
      numeric: "${{ input.list[0].name }}"
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(
        run.result,
        Some(json!({"s": "a=x b=[]", "bad": {"a": 1, "b": 2}, "mixed": "obj={\"a\":1,\"b\":2}", "numeric": "first"}))
    );
    Ok(())
}

#[test]
fn template_longer_than_one_thousand_characters_still_resolves() -> Res {
    let filler = "lorem ".repeat(200);
    let yaml = format!(
        "entry: step1\nfinish: mapping\nnodes:\n  step1: {{step: noop, config: {{a: \"A\"}}, next: mapping}}\n  mapping: {{step: noop, config: {{s: \"{filler}value=${{{{ input.a }}}}\"}}}}\n"
    );
    let run = Plan::new(&yaml).input(json!({})).run()?;
    let rendered = run.result.as_ref().and_then(|v| v["s"].as_str().map(str::to_owned)).unwrap_or_default();
    assert!(rendered.len() > 1000);
    assert!(rendered.ends_with("value=A"));
    Ok(())
}
