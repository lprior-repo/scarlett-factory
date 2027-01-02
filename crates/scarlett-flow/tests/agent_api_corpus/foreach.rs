use crate::harness::*;
use scarlett_flow::engine::RunStatus;
use serde_json::json;

fn map_plus_eleven(max_parallel: u32) -> String {
    format!(
        r#"
entry: map
finish: final
nodes:
  map:
    step: noop
    for_each: {{items: "${{{{ input }}}}", max_parallel: {max_parallel}, until: final}}
    config: {{value: "${{{{ item.value + 11 }}}}"}}
    next: {{to: final, when: "success()"}}
  final:
    step: noop
    config:
      values: "${{{{ pluck(inputs, 'value') }}}}"
      finalValue: "${{{{ reduce_sum }}}}"
"#
    )
}

const SUM_FINAL_THREE: &str = "${{ inputs[0].value.value + inputs[1].value.value + inputs[2].value.value }}";
const SUM_FINAL_FOUR: &str =
    "${{ inputs[0].value.value + inputs[1].value.value + inputs[2].value.value + inputs[3].value.value }}";

fn plan(max_parallel: u32, sum: &str) -> String {
    map_plus_eleven(max_parallel).replace("${{ reduce_sum }}", sum)
}

#[test]
fn single_item_concurrency_runs_iterations_one_at_a_time_in_order() -> Res {
    let run = Plan::new(&plan(1, SUM_FINAL_THREE)).input(json!([{"value": 1}, {"value": 22}, {"value": 333}])).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.max_inflight, 1);
    assert_eq!(run.order(), vec!["map#0", "map#1", "map#2", "final"]);
    assert_eq!(
        run.result,
        Some(json!({"values": [{"value": 12}, {"value": 33}, {"value": 344}], "finalValue": 1 + 11 + (22 + 11) + (333 + 11)}))
    );
    Ok(())
}

#[test]
fn omitted_concurrency_runs_one_iteration_at_a_time() -> Res {
    let source = plan(1, SUM_FINAL_THREE).replace(", max_parallel: 1", "");
    let run = Plan::new(&source)
        .input(json!([{"value": 1}, {"value": 22}, {"value": 333}]))
        .order(Order::Reverse)
        .run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.max_inflight, 1);
    assert_eq!(run.order(), vec!["map#0", "map#1", "map#2", "final"]);
    assert_eq!(run.result, Some(json!({"values": [{"value": 12}, {"value": 33}, {"value": 344}], "finalValue": 389})));
    Ok(())
}

#[test]
fn concurrency_three_runs_all_iterations_together() -> Res {
    let run = Plan::new(&plan(3, SUM_FINAL_THREE)).input(json!([{"value": 1}, {"value": 22}, {"value": 333}])).order(Order::Reverse).run()?;
    assert_eq!(run.max_inflight, 3);
    assert_eq!(
        run.result,
        Some(json!({"values": [{"value": 12}, {"value": 33}, {"value": 344}], "finalValue": 389}))
    );
    Ok(())
}

#[test]
fn partial_concurrency_peaks_at_exactly_two() -> Res {
    let run = Plan::new(&plan(2, SUM_FINAL_FOUR)).input(json!([{"value": 1}, {"value": 2}, {"value": 3}, {"value": 4}])).run()?;
    assert_eq!(run.max_inflight, 2);
    assert_eq!(
        run.result,
        Some(json!({"values": [{"value": 12}, {"value": 13}, {"value": 14}, {"value": 15}], "finalValue": 12 + 13 + 14 + 15}))
    );
    Ok(())
}

#[test]
fn chained_steps_before_foreach_and_aggregate_after() -> Res {
    let yaml = r#"
entry: generate
finish: sum
nodes:
  generate:
    step: noop
    config: "${{ [{value: 1}, {value: input.count - 1}, {value: input.count}] }}"
    next: transform
  transform:
    step: noop
    for_each: {items: "${{ input }}", max_parallel: 3, until: sum}
    config: {doubled: "${{ item.value * 2 }}"}
    next: {to: sum, when: "success()"}
  sum:
    step: noop
    config:
      transformed: "${{ pluck(inputs, 'value') }}"
      total: "${{ inputs[0].value.doubled + inputs[1].value.doubled + inputs[2].value.doubled }}"
"#;
    let run = Plan::new(yaml).input(json!({"count": 3})).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.output("generate"), Some(&json!([{"value": 1}, {"value": 2}, {"value": 3}])));
    assert_eq!(
        run.result,
        Some(json!({"transformed": [{"doubled": 2}, {"doubled": 4}, {"doubled": 6}], "total": 12}))
    );
    Ok(())
}

#[test]
fn state_written_by_an_iteration_is_visible_to_the_next_iteration() -> Res {
    let yaml = r#"
entry: each
finish: collect
nodes:
  each:
    step: noop
    for_each: {items: "${{ input }}", max_parallel: 1, until: collect}
    config: {item: "${{ item }}"}
    select:
      - when: "output.item == 1"
        to: s1
      - when: "output.item == 2"
        to: s2
  s1: {step: noop, config: {seen: "${{ kv.output }}"}, next: merge}
  s2: {step: noop, config: {set_state: {output: 2}}, next: merge}
  merge: {step: noop, join: any, config: "${{ input }}", next: {to: collect, when: "success()"}}
  collect: {step: noop, config: "${{ inputs }}"}
"#;
    let run = Plan::new(yaml).input(json!([2, 1])).run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.state.get("output"), Some(&json!(2)));
    assert_eq!(run.output("s1#1"), Some(&json!({"seen": 2})));
    assert_eq!(run.order(), vec!["each#0", "s2#0", "merge#0", "each#1", "s1#1", "merge#1", "collect"]);
    Ok(())
}

#[test]
fn aggregate_results_from_foreach_iterations() -> Res {
    let yaml = r#"
entry: process
finish: aggregate
nodes:
  process:
    step: noop
    for_each: {items: "${{ input }}", max_parallel: 3, until: aggregate}
    config: {name: "${{ upper(item.name) }}", score: "${{ item.score * 10 }}"}
    next: {to: aggregate, when: "success()"}
  aggregate:
    step: noop
    config:
      processed: "${{ pluck(inputs, 'value') }}"
      names: "${{ pluck(pluck(inputs, 'value'), 'name') }}"
      totalScore: "${{ inputs[0].value.score + inputs[1].value.score + inputs[2].value.score }}"
      count: "${{ len(inputs) }}"
"#;
    let run = Plan::new(yaml)
        .input(json!([{"name": "alice", "score": 5}, {"name": "bob", "score": 3}, {"name": "charlie", "score": 7}]))
        .order(Order::Reverse)
        .run()?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(
        run.result,
        Some(json!({
            "processed": [
                {"name": "ALICE", "score": 50},
                {"name": "BOB", "score": 30},
                {"name": "CHARLIE", "score": 70}
            ],
            "names": ["ALICE", "BOB", "CHARLIE"],
            "totalScore": 150,
            "count": 3
        }))
    );
    Ok(())
}

const BOOM: &str = r#"
entry: boom
finish: collect
nodes:
  boom:
    step: noop
    retry: {attempts: 1}
    for_each: {items: "${{ input }}", max_parallel: 2, until: collect}
    config: {item: "${{ item.n }}"}
    next: {to: collect, when: "success()"}
  collect: {step: noop, config: {done: true}}
"#;

#[test]
fn failing_iteration_fails_the_run_with_its_error_message() -> Res {
    let run = Plan::new(BOOM)
        .input(json!([{"n": 1}, {"n": 2}]))
        .fault("boom", Fault::OnValue(json!(1)))
        .detail_on("boom", json!(1), "first failure")
        .run()?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.messages.get("boom#0").map(String::as_str), Some("first failure"));
    assert_eq!(run.status_of("boom#1"), Some(scarlett_flow::engine::Status::Success));
    assert!(!run.ran("collect"));
    Ok(())
}

#[test]
fn second_failing_iteration_does_not_replace_the_first_failure() -> Res {
    let run = Plan::new(BOOM)
        .input(json!([{"n": 1}, {"n": 2}]))
        .fault("boom", Fault::Always)
        .detail_on("boom", json!(1), "first failure")
        .detail_on("boom", json!(2), "second failure")
        .run()?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.messages.get("boom#0").map(String::as_str), Some("first failure"));
    assert_eq!(run.first_failure.as_deref(), Some("first failure"));
    assert!(!run.ran("collect"));
    Ok(())
}

#[test]
fn run_failure_is_the_earliest_failing_iteration_in_completion_order() -> Res {
    let run = Plan::new(BOOM)
        .input(json!([{"n": 1}, {"n": 2}]))
        .fault("boom", Fault::Always)
        .detail_on("boom", json!(1), "first failure")
        .detail_on("boom", json!(2), "second failure")
        .order(Order::Reverse)
        .run()?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.first_failure.as_deref(), Some("second failure"));
    assert!(!run.ran("collect"));
    Ok(())
}

#[test]
fn items_expression_that_errors_fails_the_run_without_running_iterations() -> Res {
    let broken = BOOM.replace("items: \"${{ input }}\"", "items: \"${{ input.missing.deeper[0] / 0 }}\"");
    let run = Plan::new(&broken).input(json!([{"n": 1}])).run()?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.count("boom#0"), 0);
    Ok(())
}
