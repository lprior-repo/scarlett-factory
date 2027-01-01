use crate::harness::*;
use scarlett_flow::engine::RunStatus;
use serde_json::json;

const CHAINS: &str = r#"
entry: step1
finish: step4
nodes:
  step1:
    step: noop
    config: {status: "${{ input.status }}", value: "${{ default(kv.value, null) }}"}
    select:
      - when: "output.status == 'success'"
        to: step2
      - when: "output.status == 'failed'"
        to: step3
  step2: {step: noop, config: {result: "step2", value: "${{ default(kv.value, null) }}"}, next: step4}
  step3: {step: noop, config: {result: "step3", value: "${{ default(kv.value, null) }}"}, next: step4}
  step4: {step: noop, join: any, config: {result: "${{ input.result }}", value: "${{ default(kv.value, null) }}"}}
"#;

#[test]
fn conditional_chain_follows_the_success_arm() -> Res {
    let run = Plan::new(CHAINS).input(json!({"status": "success"})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert!(!run.ran("step3"));
    assert_eq!(run.output("step1").and_then(|v| v.get("status")), Some(&json!("success")));
    assert_eq!(run.output("step2").and_then(|v| v.get("result")), Some(&json!("step2")));
    assert_eq!(run.output("step4").and_then(|v| v.get("result")), Some(&json!("step2")));
    Ok(())
}

#[test]
fn conditional_chain_follows_the_failed_arm() -> Res {
    let run = Plan::new(CHAINS).input(json!({"status": "failed"})).run()?;
    assert!(!run.ran("step2"));
    assert_eq!(run.output("step4").and_then(|v| v.get("result")), Some(&json!("step3")));
    Ok(())
}

#[test]
fn conditional_chain_carries_state_through_every_step() -> Res {
    let yaml = CHAINS
        .replace("entry: step1", "entry: seed")
        .replace("nodes:\n", "nodes:\n  seed: {step: noop, config: {set_state: {value: \"test-state\"}, status: \"${{ input.status }}\"}, next: step1}\n");
    let run = Plan::new(&yaml).input(json!({"status": "success"})).run()?;
    assert_eq!(run.output("step1"), Some(&json!({"status": "success", "value": "test-state"})));
    assert_eq!(run.output("step2"), Some(&json!({"result": "step2", "value": "test-state"})));
    assert_eq!(run.output("step4"), Some(&json!({"result": "step2", "value": "test-state"})));
    assert!(!run.ran("step3"));
    Ok(())
}

#[test]
fn failing_dependency_stops_the_chain_and_keeps_the_error_message() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: {}, next: {to: step2, when: "success()"}}
  step2: {step: noop, config: {}}
"#;
    let run = Plan::new(yaml)
        .input(json!({}))
        .fault("step1", Fault::Always)
        .detail("step1", "Failed", json!({}))
        .run()?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.count("step1"), 1);
    assert!(!run.ran("step2"));
    assert_eq!(run.status_of("step1"), Some(scarlett_flow::engine::Status::Failure));
    assert_eq!(run.messages.get("step1").map(String::as_str), Some("Failed"));
    Ok(())
}

#[test]
fn unmatched_second_branch_leaves_the_taken_first_branch_result_intact() -> Res {
    let yaml = r#"
entry: step1
nodes:
  step1:
    step: noop
    config: {status: "success"}
    select:
      - when: "output.status == 'success'"
        to: step2
  step2:
    step: noop
    config: {result: "step2"}
    select:
      - when: "output.result == 'unexpected value'"
        to: step3
  step3: {step: noop, config: {result: "step3"}}
"#;
    let run = Plan::new(yaml).input(json!({"status": "success"})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.order(), vec!["step1", "step2"]);
    assert_eq!(run.output("step1"), Some(&json!({"status": "success"})));
    assert_eq!(run.output("step2"), Some(&json!({"result": "step2"})));
    Ok(())
}

#[test]
fn condition_reads_another_step_result_by_name() -> Res {
    let yaml = r#"
entry: step1
nodes:
  step1:
    step: noop
    config: {count: 5}
    select:
      - when: "nodes.step1.output.count > 3"
        to: step2
  step2: {step: noop, config: {}}
"#;
    let run = Plan::new(yaml).input(json!({"count": 5})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.order(), vec!["step1", "step2"]);
    assert_eq!(run.output("step1"), Some(&json!({"count": 5})));
    Ok(())
}

const COMPLEX: &str = r#"
entry: step1
nodes:
  step1:
    step: noop
    config: {status: "partial", score: 75, flags: {isValid: true}}
    select:
      - when: "output.status == 'success' || (output.status == 'partial' && output.score >= 70)"
        to: step2
  step2:
    step: noop
    config: {result: "step2", payload: "${{ input }}"}
    select:
      - when: "not(output.result) || nodes.step1.output.score < 70"
        to: step3
  step3: {step: noop, config: {result: "step3"}}
"#;

#[test]
fn nested_and_or_conditions_select_step2_and_skip_step3() -> Res {
    let run = Plan::new(COMPLEX).input(json!({})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.order(), vec!["step1", "step2"]);
    assert_eq!(
        run.output("step2"),
        Some(&json!({"result": "step2", "payload": {"status": "partial", "score": 75, "flags": {"isValid": true}}}))
    );
    Ok(())
}

#[test]
fn nested_and_or_conditions_route_to_step3_when_score_is_low() -> Res {
    let low = COMPLEX.replace("score: 75", "score: 50").replace("output.score >= 70", "output.score >= 40");
    let run = Plan::new(&low).input(json!({})).run()?;
    assert_eq!(run.order(), vec!["step1", "step2", "step3"]);
    Ok(())
}

#[test]
fn two_independent_chains_run_in_parallel_and_end_with_their_last_steps() -> Res {
    let parent = r#"
entry: start
finish: join
nodes:
  start:
    step: noop
    config: {}
    parallel:
      - {to: nestedA}
      - {to: nestedB}
  nestedA: {step: workflow, config: {workflow: a, input: "${{ input }}"}, next: join}
  nestedB: {step: workflow, config: {workflow: b, input: "${{ input }}"}, next: join}
  join: {step: noop, join: all, config: {}}
"#;
    let chain_a = r#"
entry: step1
finish: step3
nodes:
  step1: {step: noop, config: {result: "success1"}, next: step2}
  step2: {step: noop, config: {result: "success2"}, next: step3}
  step3: {step: noop, config: {result: "success3"}}
"#;
    let chain_b = r#"
entry: step4
finish: step5
nodes:
  step4: {step: noop, config: {result: "success4"}, next: step5}
  step5: {step: noop, config: {result: "success5"}}
"#;
    let run = Plan::new(parent).input(json!({})).child("a", chain_a).child("b", chain_b).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.max_inflight, 2);
    assert_eq!(run.output("nestedA"), Some(&json!({"result": "success3"})));
    assert_eq!(run.output("nestedB"), Some(&json!({"result": "success5"})));
    Ok(())
}
