use crate::harness::*;
use scarlett_flow::engine::RunStatus;
use scarlett_flow::yaml;
use serde_json::json;

const SINGLE: &str = r#"
entry: step1
finish: step1
nodes:
  step1: {step: noop, config: {result: "success"}}
"#;

#[test]
fn single_step_workflow_succeeds_with_its_output() -> Res {
    let run = Plan::new(SINGLE).input(json!({})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.order(), vec!["step1"]);
    assert_eq!(run.output("step1"), Some(&json!({"result": "success"})));
    Ok(())
}

#[test]
fn three_runs_of_one_workflow_each_start_the_step_once() -> Res {
    for _ in 0..3 {
        let run = Plan::new(SINGLE).input(json!({})).run()?;
        assert_eq!(run.status, RunStatus::Success);
        assert_eq!(run.count("step1"), 1);
    }
    Ok(())
}

#[test]
fn state_seeded_by_first_step_is_read_and_extended_by_the_next() -> Res {
    let yaml = r#"
entry: seed
finish: step1
nodes:
  seed: {step: noop, config: {set_state: {value: "test-state"}}, next: step1}
  step1:
    step: noop
    config:
      result: "success"
      value: "${{ kv.value }}!!!"
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.output("step1"), Some(&json!({"result": "success", "value": "test-state!!!"})));
    Ok(())
}

#[test]
fn partial_state_updates_merge_into_existing_keys() -> Res {
    let yaml = r#"
entry: seed
finish: read
nodes:
  seed: {step: noop, config: {set_state: {a: 1, b: 2, c: 3}}, next: first}
  first: {step: noop, config: {set_state: {b: 3}}, next: second}
  second: {step: noop, config: {set_state: {c: 4}}, next: read}
  read: {step: noop, config: {a: "${{ kv.a }}", b: "${{ kv.b }}", c: "${{ kv.c }}"}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.result, Some(json!({"a": 1, "b": 3, "c": 4})));
    Ok(())
}

#[test]
fn parallel_branches_each_keep_the_state_keys_they_wrote() -> Res {
    let yaml = r#"
entry: seed
finish: read
nodes:
  seed:
    step: noop
    config: {set_state: {a: 1, b: 2, c: 3}}
    parallel:
      - {to: left}
      - {to: right}
  left: {step: noop, config: {set_state: {b: 3}}, next: read}
  right: {step: noop, config: {set_state: {c: 4}}, next: read}
  read: {step: noop, join: all, config: {a: "${{ kv.a }}", b: "${{ kv.b }}", c: "${{ kv.c }}"}}
"#;
    for order in [Order::Forward, Order::Reverse] {
        let run = Plan::new(yaml).input(json!({})).order(order).run()?;
        assert_eq!(run.result, Some(json!({"a": 1, "b": 3, "c": 4})));
    }
    Ok(())
}

#[test]
fn two_steps_run_in_sequence_with_their_outputs() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: {value: "step1-result"}, next: step2}
  step2: {step: noop, config: {value: "step2-result"}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.order(), vec!["step1", "step2"]);
    assert_eq!(run.output("step1"), Some(&json!({"value": "step1-result"})));
    assert_eq!(run.output("step2"), Some(&json!({"value": "step2-result"})));
    Ok(())
}

#[test]
fn two_steps_run_in_parallel_with_their_outputs() -> Res {
    let yaml = r#"
entry: start
finish: join
nodes:
  start:
    step: noop
    config: {}
    parallel:
      - {to: step1}
      - {to: step2}
  step1: {step: noop, config: {value: "step1"}, next: join}
  step2: {step: noop, config: {value: "step2"}, next: join}
  join: {step: noop, join: all, config: {}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.max_inflight, 2);
    assert_eq!(run.output("step1"), Some(&json!({"value": "step1"})));
    assert_eq!(run.output("step2"), Some(&json!({"value": "step2"})));
    Ok(())
}

const BAIL: &str = r#"
entry: step1
finish: done
nodes:
  step1:
    step: noop
    config: {result: "${{ concat('step1: ', input.value) }}", value: "${{ input.value }}"}
    select:
      - when: "output.value == 'bail'"
        to: bailed
      - to: step2
  bailed: {step: noop, config: {result: "bailed"}, next: done}
  step2: {step: noop, config: {result: "${{ concat('step2: ', input.result) }}"}, next: done}
  done: {step: noop, join: any, config: "${{ input }}"}
"#;

#[test]
fn early_exit_route_skips_the_remaining_step_only_when_taken() -> Res {
    let bailed = Plan::new(BAIL).input(json!({"value": "bail"})).run()?;
    assert_eq!(bailed.result, Some(json!({"result": "bailed"})));
    assert!(!bailed.ran("step2"));
    let continued = Plan::new(BAIL).input(json!({"value": "no-bail"})).run()?;
    assert_eq!(continued.output("step2"), Some(&json!({"result": "step2: step1: no-bail"})));
    assert_eq!(continued.result, Some(json!({"result": "step2: step1: no-bail"})));
    assert!(!continued.ran("bailed"));
    Ok(())
}

#[test]
fn state_is_visible_to_both_parallel_steps() -> Res {
    let yaml = r#"
entry: seed
finish: join
nodes:
  seed:
    step: noop
    config: {set_state: {value: "test-state"}}
    parallel:
      - {to: step1}
      - {to: step2}
  step1: {step: noop, config: {value: "step1", stateValue: "${{ kv.value }}"}, next: join}
  step2: {step: noop, config: {value: "step2", stateValue: "${{ kv.value }}"}, next: join}
  join: {step: noop, join: all, config: {}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.output("step1"), Some(&json!({"value": "step1", "stateValue": "test-state"})));
    assert_eq!(run.output("step2"), Some(&json!({"value": "step2", "stateValue": "test-state"})));
    Ok(())
}

#[test]
fn nested_result_of_the_finish_step_is_the_workflow_result() -> Res {
    let yaml = r#"
entry: step1
finish: step1
nodes:
  step1: {step: noop, config: {nested: {value: "step1-data"}}}
"#;
    let run = Plan::new(yaml).input(json!({})).run()?;
    assert_eq!(run.result, Some(json!({"nested": {"value": "step1-data"}})));
    Ok(())
}

#[test]
fn run_input_reaches_the_first_step_unchanged() -> Res {
    let yaml = r#"
entry: step1
finish: step1
nodes:
  step1: {step: noop, config: {received: "${{ input }}"}}
"#;
    let run = Plan::new(yaml).input(json!({"foo": "hello", "bar": 42})).run()?;
    assert_eq!(run.result, Some(json!({"received": {"foo": "hello", "bar": 42}})));
    Ok(())
}

#[test]
fn workflow_without_an_execution_flow_is_rejected_with_a_location() {
    let error = match yaml::load("nodes: {}\n") {
        Err(error) => error,
        Ok(_) => return assert!(false, "empty workflow admitted"),
    };
    assert_eq!(error.message, "invalid node count");
    assert_eq!((error.line, error.column), (1, 8));
}
