
use scarlett_flow::engine::{Admission, Choice, Control, Outcome, Record, RunStatus, State, Status};
use scarlett_flow::ids::FiringId;
use scarlett_flow::{Command, Event, Out, apply, replay, start, yaml};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::rc::Rc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Clone, Copy)]
enum Order {
    First,
    Last,
}

struct Run {
    status: RunStatus,
    result: Option<Value>,
    started: Vec<(String, Value)>,
    peak: usize,
    errors: String,
    completed: Vec<Value>,
    cancelled: usize,
}

impl Run {
    fn configs(&self, prefix: &str) -> Vec<Value> {
        self.started
            .iter()
            .filter(|(name, _)| name.starts_with(prefix))
            .map(|(_, config)| config.clone())
            .collect()
    }

    fn ran(&self, name: &str) -> bool {
        self.started.iter().any(|(started, _)| started == name)
    }
}

struct Pending {
    firing: FiringId,
    attempt: u32,
    outcome: Outcome,
}

fn route(groups: Vec<scarlett_flow::engine::Proposal>) -> Vec<Choice> {
    groups
        .into_iter()
        .map(|group| Choice {
            group: group.group,
            edge: group.candidates.first().map(|candidate| candidate.edge),
            blocked: false,
            draw: None,
            reason: None,
        })
        .collect()
}

fn execute(
    source: &str,
    input: &Value,
    order: Order,
    fails: &dyn Fn(&str, &Value) -> bool,
) -> Result<Run, Box<dyn std::error::Error>> {
    let checked = yaml::load(source)?;
    let finish = checked.graph().finish;
    let mut state = start(checked.clone());
    let mut events = VecDeque::from([Event::Started {
        context: Rc::new(json!({ "input": input })),
        entry: None,
        execution: 1,
        max_executions: 1,
    }]);
    let mut pending: VecDeque<Pending> = VecDeque::new();
    let mut run = Run { status: RunStatus::Failed, result: None, started: Vec::new(), peak: 0, completed: Vec::new(), errors: String::new(), cancelled: 0 };
    let mut log: Vec<Record> = Vec::new();
    let mut out = Out::default();
    for _ in 0..100_000 {
        let event = match events.pop_front() {
            Some(event) => event,
            None => {
                let next = match order {
                    Order::First => pending.pop_front(),
                    Order::Last => pending.pop_back(),
                };
                let Some(done) = next else { break };
                run.completed.push(done.outcome.output.as_ref().clone());
                Event::Finished { firing: done.firing, attempt: done.attempt, outcome: done.outcome }
            }
        };
        (state, out) = apply(state, event, out);
        log.append(&mut out.records);
        for command in out.commands.drain(..) {
            match command {
                Command::Admit { firing, attempt } => events.push_back(Event::Admitted {
                    firing,
                    attempt,
                    decision: Admission::Admit,
                }),
                Command::Acquire(scope) => events.push_back(Event::Acquired(scope)),
                Command::Release(_) | Command::Finish { .. } => {}
                Command::Start { firing, node, attempt, config, .. } => {
                    let name = state.live().graph().nodes[node.as_usize()].name.clone();
                    let config = Rc::unwrap_or_clone(config);
                    let status = if fails(&name, &config) { Status::Failure } else { Status::Success };
                    let output = if status == Status::Success { config.clone() } else { Value::Null };
                    run.started.push((name.clone(), config));
                    events.push_back(Event::StepStarted { firing, attempt });
                    let outcome = Outcome::new(status, output);
                    if name.contains("__body") {
                        pending.push_back(Pending { firing, attempt, outcome });
                        run.peak = run.peak.max(pending.len());
                    } else {
                        events.push_back(Event::Finished { firing, attempt, outcome });
                    }
                }
                Command::Control { firing, control: Control::Cancel } => {
                    run.cancelled += 1;
                    if let Some(held) = pending.iter_mut().find(|held| held.firing == firing) {
                        held.outcome = Outcome::new(Status::Cancelled, Value::Null);
                    }
                }
                Command::Resolve { firing, attempt, groups, .. } => {
                    events.push_back(Event::Routed { firing, attempt, choices: route(groups) });
                }
                other => return Err(format!("unexpected command {other:?}").into()),
            }
        }
    }
    assert!(state.finished(), "run stalled: {:?}", state.errors());
    run.status = state.status();
    run.errors = format!("{:?}", state.errors());
    let finish_name = finish.map(|id| state.live().graph().nodes[id.as_usize()].name.clone());
    if finish_name.is_some_and(|name| run.ran(&name)) {
        run.result = finish.and_then(|id| state.result(id)).map(|result| result.output.as_ref().clone());
    }
    let restored: State = replay(checked, &log)?;
    assert!(state.snapshot()? == restored.snapshot()?, "replay diverged");
    assert_eq!(restored.status(), run.status);
    Ok(run)
}



fn no_failures(_: &str, _: &Value) -> bool {
    false
}

fn each_source(items: &str, max: u32, concurrency: u32, value: &str) -> String {
    format!(
        "version: scarlett/v1\nname: each\nsteps:\n  - id: each\n    for_each:\n      items: '{items}'\n      max_items: {max}\n      concurrency: {concurrency}\n      value: '{value}'\n      output: out\n  - id: done\n    finish: {{result: out}}\n"
    )
}

fn reduce_source(items: &str, max: u32, initial: &str, value: &str) -> String {
    format!(
        "version: scarlett/v1\nname: fold\nsteps:\n  - id: fold\n    reduce:\n      items: '{items}'\n      max_items: {max}\n      initial: '{initial}'\n      value: '{value}'\n      output: out\n  - id: done\n    finish: {{result: out}}\n"
    )
}

fn repeat_source(initial: &str, value: &str, condition: &str, max: u32) -> String {
    format!(
        "version: scarlett/v1\nname: again\nsteps:\n  - id: again\n    repeat:\n      initial: '{initial}'\n      value: '{value}'\n      {condition}\n      max_iterations: {max}\n      output: out\n  - id: done\n    finish: {{result: out}}\n"
    )
}

fn run_pure(source: &str, order: Order) -> Result<Run, Box<dyn std::error::Error>> {
    execute(source, &json!({}), order, &no_failures)
}

fn line_of(source: &str, needle: &str) -> Result<usize, Box<dyn std::error::Error>> {
    let index = source
        .lines()
        .position(|line| line.contains(needle))
        .ok_or("needle not in source")?;
    Ok(index + 1)
}

fn rejected(source: &str) -> Result<(usize, String), Box<dyn std::error::Error>> {
    let error = yaml::load(source).err().ok_or("source was admitted")?;
    assert!(error.column > 0, "{error}");
    Ok((usize::try_from(error.line)?, error.message))
}

fn assert_failed_without_result(run: &Run) {
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.result, None);
    assert!(!run.ran("done"));
}


#[test]
fn for_each_empty_input_publishes_an_empty_list_without_running_the_body() -> TestResult {
    let run = run_pure(&each_source("[]", 3, 2, "item * 10 + index"), Order::First)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!([])));
    assert!(run.configs("each__body").is_empty());
    assert!(run.ran("done"));
    Ok(())
}

#[test]
fn for_each_one_item_binds_item_and_index() -> TestResult {
    let run = run_pure(&each_source("[5]", 3, 2, "item * 10 + index"), Order::First)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!([50])));
    assert_eq!(run.configs("each__body"), [json!(50)]);
    Ok(())
}

#[test]
fn for_each_publishes_in_item_order_even_when_items_finish_in_reverse() -> TestResult {
    for order in [Order::First, Order::Last] {
        let run = run_pure(&each_source("[1, 2, 3]", 3, 3, "item * 10 + index"), order)?;
        assert_eq!(run.status, RunStatus::Success);
        assert_eq!(run.result, Some(json!([10, 21, 32])));
    }
    let reversed = run_pure(&each_source("[1, 2, 3]", 3, 3, "item * 10 + index"), Order::Last)?;
    assert_eq!(reversed.peak, 3);
    assert_eq!(reversed.configs("each__body"), [json!(10), json!(21), json!(32)]);
    assert_eq!(reversed.completed, [json!(32), json!(21), json!(10)]);
    Ok(())
}

#[test]
fn for_each_concurrency_is_a_ceiling_on_items_in_flight() -> TestResult {
    let source = each_source("[1, 2, 3, 4, 5]", 5, 2, "item * 10 + index");
    for order in [Order::First, Order::Last] {
        let run = run_pure(&source, order)?;
        assert_eq!(run.status, RunStatus::Success);
        assert_eq!(run.result, Some(json!([10, 21, 32, 43, 54])));
        assert_eq!(run.peak, 2);
    }
    let serial = run_pure(&each_source("[1, 2, 3]", 3, 1, "item * 10 + index"), Order::Last)?;
    assert_eq!(serial.peak, 1);
    assert_eq!(serial.result, Some(json!([10, 21, 32])));
    assert_eq!(serial.configs("each__body"), [json!(10), json!(21), json!(32)]);
    Ok(())
}

#[test]
fn for_each_accepts_exactly_max_items_and_rejects_one_more_before_any_item_runs() -> TestResult {
    let source = each_source("input.items", 3, 2, "item + 1");
    let at_limit = execute(&source, &json!({"items": [1, 2, 3]}), Order::First, &no_failures)?;
    assert_eq!(at_limit.status, RunStatus::Success);
    assert_eq!(at_limit.result, Some(json!([2, 3, 4])));
    let over = execute(&source, &json!({"items": [1, 2, 3, 4]}), Order::First, &no_failures)?;
    assert_failed_without_result(&over);
    assert!(over.configs("each__body").is_empty());
    assert!(over.configs("each__each").is_empty());
    for not_a_list in [json!(null), json!("abc"), json!({"a": 1}), json!(7)] {
        let bad = execute(&source, &json!({"items": not_a_list}), Order::First, &no_failures)?;
        assert_failed_without_result(&bad);
        assert!(bad.configs("each__body").is_empty());
    }
    Ok(())
}

#[test]
fn for_each_literal_list_over_the_limit_is_rejected_at_load_with_step_and_line() -> TestResult {
    let source = each_source("[1, 2, 3, 4]", 3, 2, "item");
    let (line, message) = rejected(&source)?;
    assert_eq!(line, line_of(&source, "items:")?);
    assert!(message.contains("for_each step `each`"), "{message}");
    assert!(message.contains("max_items (3)"), "{message}");
    yaml::load(&each_source("[1, 2, 3]", 3, 2, "item"))?;
    Ok(())
}

#[test]
fn for_each_item_failure_in_the_middle_fails_the_run_and_stops_later_items() -> TestResult {
    let source = each_source("[1, 2, 3, 4]", 4, 1, "item * 10 + index");
    let run = execute(&source, &json!({}), Order::First, &|name, config| {
        name.starts_with("each__body") && *config == json!(32)
    })?;
    assert_failed_without_result(&run);
    assert_eq!(run.configs("each__body"), [json!(10), json!(21), json!(32)]);
    assert!(!run.ran("each__gather"));
    assert!(!run.ran("each"));
    Ok(())
}

#[test]
fn for_each_concurrent_failure_cancels_siblings_and_publishes_nothing() -> TestResult {
    let source = each_source("[1, 2, 3, 4]", 4, 4, "item * 10 + index");
    let run = execute(&source, &json!({}), Order::Last, &|name, config| {
        name.starts_with("each__body") && *config == json!(21)
    })?;
    assert_failed_without_result(&run);
    assert!(!run.ran("each__gather"));
    assert!(!run.ran("each"));
    Ok(())
}

#[test]
fn for_each_body_evaluation_error_fails_the_run() -> TestResult {
    let source = each_source("[[1], [2, 3], 5, [4]]", 4, 1, "len(item)");
    let run = run_pure(&source, Order::First)?;
    assert_failed_without_result(&run);
    assert_eq!(run.configs("each__body"), [json!(1), json!(2)]);
    Ok(())
}

#[test]
fn for_each_can_run_an_engine_step_per_item() -> TestResult {
    let source = "version: scarlett/v1\nsteps:\n  - id: each\n    for_each:\n      items: '[\"a\", \"b\"]'\n      max_items: 2\n      concurrency: 1\n      step: process\n      config: {command: 'echo ${{ item }}'}\n      output: out\n  - id: done\n    finish: {result: out}\n";
    let run = run_pure(source, Order::First)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(
        run.result,
        Some(json!([{"command": "echo a"}, {"command": "echo b"}]))
    );
    let failed = execute(source, &json!({}), Order::First, &|name, config| {
        name.starts_with("each__body") && config["command"] == "echo b"
    })?;
    assert_failed_without_result(&failed);
    Ok(())
}


#[test]
fn reduce_empty_input_publishes_the_initial_value() -> TestResult {
    let run = run_pure(&reduce_source("[]", 3, "7", "acc + item"), Order::First)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!(7)));
    assert!(run.configs("fold__body").is_empty());
    Ok(())
}

#[test]
fn reduce_one_item_applies_the_body_once() -> TestResult {
    let run = run_pure(&reduce_source("[4]", 3, "1", "acc + item"), Order::First)?;
    assert_eq!(run.result, Some(json!(5)));
    assert_eq!(run.configs("fold__body"), [json!(5)]);
    Ok(())
}

#[test]
fn reduce_folds_in_item_order_with_local_acc_item_and_index() -> TestResult {
    let run = run_pure(&reduce_source("[1, 2, 3]", 3, "0", "acc * 10 + item"), Order::First)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!(123)));
    assert_eq!(run.configs("fold__body"), [json!(1), json!(12), json!(123)]);
    let indexed = run_pure(
        &reduce_source("[5, 6, 7]", 3, "[]", "concat(acc, [item * 10 + index])"),
        Order::First,
    )?;
    assert_eq!(indexed.result, Some(json!([50, 61, 72])));
    Ok(())
}

#[test]
fn reduce_accepts_exactly_max_items_and_rejects_one_more() -> TestResult {
    let source = reduce_source("input.items", 3, "0", "acc + item");
    let at_limit = execute(&source, &json!({"items": [1, 2, 3]}), Order::First, &no_failures)?;
    assert_eq!(at_limit.result, Some(json!(6)));
    let over = execute(&source, &json!({"items": [1, 2, 3, 4]}), Order::First, &no_failures)?;
    assert_failed_without_result(&over);
    assert!(over.configs("fold__body").is_empty());
    let bad = execute(&source, &json!({"items": "abc"}), Order::First, &no_failures)?;
    assert_failed_without_result(&bad);
    Ok(())
}

#[test]
fn reduce_literal_list_over_the_limit_is_rejected_at_load_with_step_and_line() -> TestResult {
    let source = reduce_source("[1, 2, 3, 4]", 3, "0", "acc + item");
    let (line, message) = rejected(&source)?;
    assert_eq!(line, line_of(&source, "items:")?);
    assert!(message.contains("reduce step `fold`"), "{message}");
    Ok(())
}

#[test]
fn reduce_failure_in_the_middle_fails_the_run_and_stops_folding() -> TestResult {
    let source = reduce_source("[1, 2, 3, 4]", 4, "0", "acc + item");
    let run = execute(&source, &json!({}), Order::First, &|name, config| {
        name.starts_with("fold__body") && *config == json!(6)
    })?;
    assert_failed_without_result(&run);
    assert_eq!(run.configs("fold__body"), [json!(1), json!(3), json!(6)]);
    Ok(())
}


#[test]
fn repeat_until_runs_the_body_first_and_stops_when_the_condition_holds() -> TestResult {
    let source = repeat_source("1", "acc * 2", "until: 'acc >= 100'", 10);
    let run = run_pure(&source, Order::First)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!(128)));
    assert_eq!(
        run.configs("again__body"),
        [2, 4, 8, 16, 32, 64, 128].map(|value| json!(value))
    );
    let once = run_pure(&repeat_source("200", "acc * 2", "until: 'acc >= 100'", 10), Order::First)?;
    assert_eq!(once.result, Some(json!(400)));
    assert_eq!(once.configs("again__body"), [json!(400)]);
    Ok(())
}

#[test]
fn repeat_while_checks_before_each_iteration_and_may_never_run() -> TestResult {
    let source = repeat_source("1", "acc * 2", "while: 'acc < 100'", 10);
    let run = run_pure(&source, Order::First)?;
    assert_eq!(run.result, Some(json!(128)));
    assert_eq!(run.configs("again__body").len(), 7);
    let never = run_pure(&repeat_source("500", "acc * 2", "while: 'acc < 100'", 10), Order::First)?;
    assert_eq!(never.status, RunStatus::Success);
    assert_eq!(never.result, Some(json!(500)));
    assert!(never.configs("again__body").is_empty());
    Ok(())
}

#[test]
fn repeat_index_is_zero_based_in_the_body_and_a_completed_count_in_the_condition() -> TestResult {
    let source = repeat_source("0", "acc + index", "until: 'index >= 4'", 10);
    let run = run_pure(&source, Order::First)?;
    assert_eq!(run.result, Some(json!(6)));
    assert_eq!(
        run.configs("again__body"),
        [0, 1, 3, 6].map(|value| json!(value))
    );
    let single = run_pure(&repeat_source("0", "acc + 5", "until: 'index == 1'", 10), Order::First)?;
    assert_eq!(single.result, Some(json!(5)));
    Ok(())
}

#[test]
fn repeat_accepts_exactly_max_iterations_and_fails_one_fewer() -> TestResult {
    for condition in ["until: 'acc >= 128'", "while: 'acc < 128'"] {
        let at_limit = run_pure(&repeat_source("1", "acc * 2", condition, 7), Order::First)?;
        assert_eq!(at_limit.status, RunStatus::Success, "{condition}");
        assert_eq!(at_limit.result, Some(json!(128)), "{condition}");
        let over = run_pure(&repeat_source("1", "acc * 2", condition, 6), Order::First)?;
        assert_failed_without_result(&over);
        assert_eq!(over.configs("again__body").len(), 6, "{condition}");
    }
    Ok(())
}

#[test]
fn repeat_failure_in_the_middle_fails_the_run_and_stops_iterating() -> TestResult {
    let source = repeat_source("1", "acc * 2", "until: 'acc >= 100'", 10);
    let run = execute(&source, &json!({}), Order::First, &|name, config| {
        name.starts_with("again__body") && *config == json!(8)
    })?;
    assert_failed_without_result(&run);
    assert_eq!(run.configs("again__body"), [json!(2), json!(4), json!(8)]);
    Ok(())
}


#[test]
fn shipped_example_computes_142_and_replays() -> TestResult {
    let source = include_str!("../examples/iteration.yaml");
    for order in [Order::First, Order::Last] {
        let run = run_pure(source, order)?;
        assert_eq!(run.status, RunStatus::Success);
        assert_eq!(run.result, Some(json!(142)));
        assert!(run.ran("squares") && run.ran("total") && run.ran("doubling") && run.ran("answer"));
    }
    Ok(())
}

#[test]
fn later_steps_read_iteration_results_and_steps_inside_a_together_branch_expand() -> TestResult {
    let source = "version: scarlett/v1\nsteps:\n  - id: seed\n    set: {output: nums, value: '[3, 4]'}\n  - id: split\n    together:\n      branches:\n        - label: squares\n          steps:\n            - id: each\n              for_each: {items: '$nums', max_items: 2, concurrency: 2, value: 'item * item', output: squares}\n        - label: sum\n          steps:\n            - id: fold\n              for_each: {items: '$nums', max_items: 2, concurrency: 1, value: 'item + 1', output: sum}\n  - id: join\n    set: {output: answer, value: '$squares[0] + $squares[1] + $sum[0] + $sum[1]'}\n  - id: done\n    finish: {result: answer}\n";
    let run = run_pure(source, Order::Last)?;
    assert_eq!(run.errors, "[]");
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!(34)));
    Ok(())
}


#[test]
fn diagnostics_name_the_step_and_point_at_the_field() -> TestResult {
    let cases: Vec<(String, &str, &str)> = vec![
        (each_source("[1]", 3, 2, "item + typo"), "value:", "for_each step `each`"),
        (each_source("[1]", 3, 2, "input"), "value:", "`input` is not available"),
        (each_source("[1]", 3, 0, "item"), "concurrency:", "concurrency must be an integer from 1 to 500"),
        (each_source("[1]", 501, 2, "item"), "max_items:", "max_items must be an integer from 1 to 500"),
        (each_source("[1]", 3, 2, "$missing"), "value:", "unknown output reference"),
        (reduce_source("[1]", 3, "0", "acc + item + typo"), "value:", "reduce step `fold`"),
        (reduce_source("[1]", 3, "0", "input"), "value:", "`input` is not available"),
        (repeat_source("1", "acc + nope", "until: 'acc > 3'", 3), "value:", "repeat step `again`"),
        (repeat_source("1", "acc", "until: 'item > 3'", 3), "until:", "`item` is not available"),
        (repeat_source("1", "acc", "until: 'acc > 3'", 1001), "max_iterations:", "from 1 to 1000"),
    ];
    for (source, marker, expected) in cases {
        let (line, message) = rejected(&source)?;
        assert_eq!(line, line_of(&source, marker)?, "{message}");
        assert!(message.contains(expected), "{message}");
    }
    Ok(())
}

#[test]
fn malformed_iteration_steps_are_rejected_not_ignored() -> TestResult {
    let base = each_source("[1]", 3, 2, "item");
    let reduce = reduce_source("[1]", 3, "0", "acc");
    let repeat = repeat_source("1", "acc", "until: 'acc > 1'", 3);
    let cases = [
        (base.replace("      max_items: 3\n", ""), "max_items is required"),
        (base.replace("      concurrency: 2\n", ""), "concurrency is required"),
        (base.replace("      output: out\n", ""), "output is required"),
        (base.replace("      value: 'item'\n", ""), "provide either value"),
        (base.replace("      output: out\n", "      output: out\n      mystery: 1\n"), "unknown key `mystery`"),
        (base.replace("      value: 'item'\n", "      value: 'item'\n      step: process\n"), "provide either value"),
        (base.replace("for_each:", "needs: [missing]\n    for_each:"), "dependency must refer to an earlier step"),
        (base.replace("    for_each:", "    finish: {result: x}\n    for_each:"), "standalone action"),
        (base.replace("    for_each:", "    repeat: {}\n    for_each:"), "exactly one of"),
        (base.replace("'item'", "'${{ item }}'"), "without ${{ }}"),
        (reduce.replace("      initial: '0'\n", ""), "initial is required"),
        (repeat.replace("      max_iterations: 3\n", ""), "max_iterations is required"),
        (repeat.replace("until: 'acc > 1'", "until: 'acc > 1'\n      while: 'acc < 1'"), "exactly one of until or while"),
        (repeat.replace("      until: 'acc > 1'\n", ""), "exactly one of until or while"),
    ];
    for (source, expected) in cases {
        let (line, message) = rejected(&source)?;
        assert!(line >= 3, "{message}");
        assert!(message.contains(expected), "{message} (wanted {expected})");
    }
    Ok(())
}

#[test]
fn iteration_outputs_are_unique_and_finish_must_stay_last() -> TestResult {
    let twice = each_source("[1]", 3, 2, "item").replace(
        "  - id: done",
        "  - id: again\n    reduce: {items: '[1]', max_items: 1, initial: 0, value: 'acc', output: out}\n  - id: done",
    );
    let (_, message) = rejected(&twice)?;
    assert!(message.contains("unique output identifier"), "{message}");
    Ok(())
}

#[test]
fn loop_results_cannot_join_other_steps() -> TestResult {
    let source = "version: scarlett/v1\nsteps:\n  - id: seed\n    set: {output: nums, value: '[3, 4]'}\n  - id: a\n    needs: [seed]\n    set: {output: one, value: '1'}\n  - id: fold\n    needs: [seed]\n    reduce: {items: '$nums', max_items: 2, initial: 0, value: 'acc + item', output: sum}\n  - id: join\n    needs: [a, fold]\n    set: {output: answer, value: '$sum'}\n";
    let (line, message) = rejected(source)?;
    assert_eq!(line, line_of(source, "needs: [a, fold]")?);
    assert!(message.contains("reduce step") || message.contains("cannot be joined"), "{message}");
    Ok(())
}

#[test]
fn iteration_without_finish_still_reports_status() -> TestResult {
    let bare = |source: &str| source.replace("  - id: done\n    finish: {result: out}\n", "");
    let empty = run_pure(&bare(&each_source("[]", 3, 2, "item")), Order::First)?;
    assert_eq!(empty.status, RunStatus::Success);
    assert!(empty.ran("each"));
    let failing = execute(&bare(&each_source("[1, 2, 3]", 3, 1, "item")), &json!({}), Order::First, &|name, config| {
        name.starts_with("each__body") && *config == json!(2)
    })?;
    assert_eq!(failing.status, RunStatus::Failed);
    assert!(!failing.ran("each"));
    let reduce = execute(&bare(&reduce_source("[1, 2, 3]", 3, "0", "acc + item")), &json!({}), Order::First, &|name, config| {
        name.starts_with("fold__body") && *config == json!(3)
    })?;
    assert_eq!(reduce.status, RunStatus::Failed);
    assert!(!reduce.ran("fold"));
    Ok(())
}

fn each_with(extra: &str) -> String {
    format!(
        "version: scarlett/v1\nsteps:\n  - id: each\n    for_each:\n      items: '[1, 2, 3]'\n      max_items: 3\n      concurrency: 1\n      output: out\n{extra}  - id: done\n    finish: {{result: out}}\n"
    )
}

#[test]
fn for_each_skips_items_whose_when_is_false_and_publishes_null_in_their_place() -> TestResult {
    let source = each_with("      value: 'item * 10'\n      when: 'item != 2'\n");
    let run = run_pure(&source, Order::First)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!([10, null, 30])));
    assert_eq!(run.configs("each__body"), [json!(10), json!(30)]);
    Ok(())
}

#[test]
fn for_each_that_tolerates_failures_finishes_every_item_and_publishes_null_for_the_failed_one() -> TestResult {
    let source = each_with("      step: noop\n      config: '${{ item }}'\n      tolerate_failures: true\n");
    let middle_fails = |name: &str, config: &Value| name.starts_with("each__body") && *config == json!(2);
    let run = execute(&source, &json!({}), Order::First, &middle_fails)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!([1, null, 3])));
    assert_eq!(run.configs("each__body"), [json!(1), json!(2), json!(3)]);
    Ok(())
}

#[test]
fn for_each_without_tolerate_failures_stops_at_the_failed_item() -> TestResult {
    let source = each_with("      step: noop\n      config: '${{ item }}'\n");
    let middle_fails = |name: &str, config: &Value| name.starts_with("each__body") && *config == json!(2);
    let run = execute(&source, &json!({}), Order::First, &middle_fails)?;
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.configs("each__body"), [json!(1), json!(2)]);
    assert!(!run.ran("each"));
    Ok(())
}

#[test]
fn loops_cannot_be_nested_inside_a_loop_and_the_rejection_points_at_the_outer_loop() -> TestResult {
    let source = each_with("      value: 'item'\n      repeat: {initial: 0, value: 'acc', until: 'true', max_iterations: 1, output: inner}\n");
    let (line, message) = rejected(&source)?;
    assert_eq!(line, line_of(&source, "items: '[1, 2, 3]'")?);
    assert!(message.contains("unknown key `repeat`"), "{message}");
    Ok(())
}

#[test]
fn a_loop_can_consume_the_published_results_of_an_earlier_loop() -> TestResult {
    let source = "version: scarlett/v1\nsteps:\n  - id: squares\n    for_each:\n      items: '[1, 2, 3]'\n      max_items: 3\n      concurrency: 2\n      value: 'item * item'\n      output: sq\n  - id: total\n    reduce:\n      items: '$sq'\n      max_items: 3\n      initial: 0\n      value: 'acc + item'\n      output: sum\n  - id: done\n    finish: {result: sum}\n";
    let run = run_pure(source, Order::Last)?;
    assert_eq!(run.status, RunStatus::Success);
    assert_eq!(run.result, Some(json!(14)));
    assert!(run.started.iter().position(|(name, _)| name == "squares__gather") < run.started.iter().position(|(name, _)| name == "total__seed"));
    Ok(())
}

#[test]
fn every_loop_form_directly_after_on_error_runs_whether_the_owner_failed_or_not() -> TestResult {
    let forms = [
        ("for_each", "for_each: {items: '[1]', max_items: 1, concurrency: 1, value: item, output: out}"),
        ("reduce", "reduce: {items: '[1]', max_items: 1, initial: 0, value: 'acc + item', output: out}"),
        ("repeat", "repeat: {initial: 0, value: 'acc + 1', until: 'acc > 1', max_iterations: 3, output: out}"),
    ];
    for (label, form) in forms {
        let source = format!(
            "version: scarlett/v1\nsteps:\n  - id: owner\n    run: work\n    on_error:\n      - id: recover\n        run: fix\n  - id: again\n    {form}\n  - id: done\n    finish: {{result: out}}\n"
        );
        for owner_fails in [true, false] {
            let run = execute(&source, &json!({}), Order::First, &|name, _| {
                owner_fails && name == "owner"
            })?;
            assert_eq!(run.status, RunStatus::Success, "{label} owner_fails={owner_fails}: {}", run.errors);
            assert!(run.result.is_some(), "{label} owner_fails={owner_fails}");
            assert_eq!(run.ran("recover"), owner_fails, "{label} owner_fails={owner_fails}");
        }
    }
    Ok(())
}
