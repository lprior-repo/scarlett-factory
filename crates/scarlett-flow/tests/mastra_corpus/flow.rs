use crate::harness::*;
use scarlett_flow::engine::RunStatus;
use serde_json::json;

const BRANCH: &str = r#"
entry: start
finish: done
nodes:
  start:
    step: noop
    config: {value: "${{ input.value }}"}
    select:
      - when: "output.value > 5"
        to: big
      - when: "output.value <= 5"
        to: small
  big: {step: noop, config: {branch: "big"}, next: done}
  small: {step: noop, config: {branch: "small"}, next: done}
  done: {step: noop, join: any, config: {branch: "${{ input.branch }}"}}
"#;

#[test]
fn conditional_branch_takes_only_matching_arm() -> Res {
    let hi = Plan::new(BRANCH).input(json!({"value": 10})).run()?;
    assert_eq!(hi.status, RunStatus::Success);
    assert_eq!(hi.order(), vec!["start", "big", "done"]);
    assert_eq!(hi.result, Some(json!({"branch": "big"})));
    let lo = Plan::new(BRANCH).input(json!({"value": 2})).run()?;
    assert_eq!(lo.order(), vec!["start", "small", "done"]);
    assert_eq!(lo.result, Some(json!({"branch": "small"})));
    Ok(())
}

#[test]
fn parallel_branches_all_run_and_join() -> Res {
    let yaml = r#"
entry: start
finish: join
nodes:
  start:
    step: noop
    config: {v: "${{ input.v }}"}
    parallel:
      - {to: a}
      - {to: b}
  a: {step: noop, config: {r: "${{ input.v + 1 }}"}, next: join}
  b: {step: noop, config: {r: "${{ input.v * 10 }}"}, next: join}
  join: {step: noop, join: all, config: {all: "${{ inputs }}"}}
"#;
    let forward = Plan::new(yaml).input(json!({"v": 3})).run()?;
    let reverse = Plan::new(yaml).input(json!({"v": 3})).order(Order::Reverse).run()?;
    assert_eq!(forward.status, RunStatus::Success);
    assert_eq!(forward.max_inflight, 2);
    assert_eq!(forward.result, reverse.result);
    assert_eq!(forward.result.as_ref().map(|v| v["all"].as_array().map(Vec::len)), Some(Some(2)));
    Ok(())
}

#[test]
fn do_until_loop_counts_to_five() -> Res {
    let yaml = r#"
entry: head
finish: done
nodes:
  head:
    step: noop
    join: any
    budget: {max_firings: 10}
    config: {n: "${{ input.n + 1 }}"}
    select:
      - when: "output.n < 5"
        to: head
        back: true
      - to: done
  done: {step: noop, config: {n: "${{ input.n }}"}}
"#;
    let r = Plan::new(yaml).input(json!({"n": 0})).run()?;
    assert_eq!(r.status, RunStatus::Success);
    assert_eq!(r.result, Some(json!({"n": 5})));
    assert_eq!(r.count("head"), 5);
    Ok(())
}

#[test]
fn loop_budget_exhaustion_fails() -> Res {
    let yaml = r#"
entry: head
finish: done
nodes:
  head:
    step: noop
    join: any
    budget: {max_firings: 3}
    config: {n: "${{ input.n + 1 }}"}
    select:
      - when: "output.n < 100"
        to: head
        back: true
      - to: done
  done: {step: noop, config: {n: "${{ input.n }}"}}
"#;
    let r = Plan::new(yaml).input(json!({"n": 0})).run()?;
    assert_ne!(r.status, RunStatus::Success);
    assert_eq!(r.count("head"), 3);
    assert!(!r.ran("done"));
    Ok(())
}

const FOREACH: &str = r#"
entry: each
finish: collect
nodes:
  each:
    step: noop
    for_each: {items: "${{ input.items }}", max_parallel: 2, until: collect}
    config: {item: "${{ item }}", sq: "${{ item * item }}"}
    next: {to: collect, when: "success()"}
  collect:
    step: noop
    config: {all: "${{ inputs }}"}
"#;

#[test]
fn foreach_parallel_collects_in_index_order() -> Res {
    let r = Plan::new(FOREACH).input(json!({"items": [1, 2, 3, 4, 5]})).order(Order::Reverse).run()?;
    assert_eq!(r.status, RunStatus::Success);
    assert_eq!(r.max_inflight, 2);
    let all = r.result.as_ref().map(|v| v["all"].clone());
    let squares: Vec<_> = all
        .as_ref()
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|e| e["value"]["sq"].clone()).collect())
        .unwrap_or_default();
    assert_eq!(squares, vec![json!(1), json!(4), json!(9), json!(16), json!(25)]);
    Ok(())
}

#[test]
fn foreach_failing_item_fails_run() -> Res {
    let r = Plan::new(FOREACH)
        .input(json!({"items": [1, 2, 3]}))
        .fault("each", Fault::OnValue(json!(2)))
        .run()?;
    assert_eq!(r.status, RunStatus::Failed);
    assert!(!r.ran("collect"));
    Ok(())
}

const SERIAL: &str = r#"
entry: collect
finish: sink
nodes:
  collect:
    step: noop
    for_each: {items: "${{ input.items }}", parallel: false, max_iterations: 5}
    config: {v: "${{ item }}", sq: "${{ item * item }}"}
    next: sink
  sink: {step: noop, config: {all: "${{ input }}"}}
"#;

#[test]
fn foreach_serial_empty_items_publishes_empty() -> Res {
    let r = Plan::new(SERIAL).input(json!({"items": []})).run()?;
    assert_eq!(r.status, RunStatus::Success);
    assert_eq!(r.result, Some(json!({"all": []})));
    Ok(())
}

#[test]
fn foreach_serial_runs_in_order() -> Res {
    let r = Plan::new(SERIAL).input(json!({"items": [1, 2, 3]})).run()?;
    assert_eq!(r.status, RunStatus::Success);
    assert_eq!(r.max_inflight, 1);
    Ok(())
}

const RETRY: &str = r#"
entry: flaky
finish: done
nodes:
  flaky:
    step: noop
    retry: {attempts: 3, delay: 100ms, factor: 2}
    config: {v: "${{ input.n }}"}
    next: {to: done, when: "success()"}
  done: {step: noop, config: {v: "${{ input.v }}"}}
"#;

#[test]
fn retry_succeeds_on_third_attempt() -> Res {
    let r = Plan::new(RETRY).input(json!({"n": 7})).fault("flaky", Fault::Attempts(vec![1, 2])).run()?;
    assert_eq!(r.status, RunStatus::Success);
    assert_eq!(r.count("flaky"), 3);
    assert_eq!(r.retry_delays, vec![100, 200]);
    assert_eq!(r.result, Some(json!({"v": 7})));
    Ok(())
}

#[test]
fn retry_exhaustion_fails_and_skips_downstream() -> Res {
    let r = Plan::new(RETRY).input(json!({"n": 7})).fault("flaky", Fault::Always).run()?;
    assert_eq!(r.status, RunStatus::Failed);
    assert_eq!(r.count("flaky"), 3);
    assert!(!r.ran("done"));
    Ok(())
}

#[test]
fn step_error_message_is_preserved() -> Res {
    let yaml = r#"
entry: step1
finish: step2
nodes:
  step1: {step: noop, config: {}, next: {to: step2, when: "success()"}}
  step2: {step: noop, config: {}}
"#;
    let r = Plan::new(yaml)
        .input(json!({}))
        .fault("step1", Fault::Always)
        .detail("step1", "Step execution failed", json!({"statusCode": 429}))
        .run()?;
    assert_eq!(r.status, RunStatus::Failed);
    assert_eq!(r.messages.get("step1").map(String::as_str), Some("Step execution failed"));
    assert!(!r.ran("step2"));
    Ok(())
}

#[test]
fn parallel_branch_failure_keeps_sibling_result() -> Res {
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
  step1: {step: noop, config: {ok: true}, next: {to: join, when: "success()"}}
  step2: {step: noop, config: {}, next: {to: join, when: "success()"}}
  join: {step: noop, join: all, config: {}}
"#;
    let r = Plan::new(yaml).input(json!({})).fault("step2", Fault::Always).run()?;
    assert_eq!(r.status, RunStatus::Failed);
    assert_eq!(r.output("step1"), Some(&json!({"ok": true})));
    assert!(!r.ran("join"));
    Ok(())
}

#[test]
fn nested_workflow_failure_fails_parent() -> Res {
    let parent = r#"
entry: inner
finish: after
nodes:
  inner: {step: workflow, config: {workflow: inner, input: "${{ input }}"}, next: {to: after, when: "success()"}}
  after: {step: noop, config: {}}
"#;
    let inner = r#"
entry: boom
finish: boom
nodes:
  boom: {step: noop, config: {}}
"#;
    let r = Plan::new(parent).input(json!({"x": 1})).child("inner", inner).fault("boom", Fault::Always).run()?;
    assert_eq!(r.status, RunStatus::Failed);
    assert!(!r.ran("after"));
    Ok(())
}

#[test]
fn nested_workflow_output_feeds_parent() -> Res {
    let parent = r#"
entry: inner
finish: after
nodes:
  inner: {step: workflow, config: {workflow: inner, input: "${{ input }}"}, next: after}
  after: {step: noop, config: {got: "${{ input.doubled }}"}}
"#;
    let inner = r#"
entry: dbl
finish: dbl
nodes:
  dbl: {step: noop, config: {doubled: "${{ input.x * 2 }}"}}
"#;
    let r = Plan::new(parent).input(json!({"x": 21})).child("inner", inner).run()?;
    assert_eq!(r.status, RunStatus::Success);
    assert_eq!(r.result, Some(json!({"got": 42})));
    Ok(())
}
