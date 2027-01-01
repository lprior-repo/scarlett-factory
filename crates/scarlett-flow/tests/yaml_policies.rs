use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, State, Status};
use scarlett_flow::{Command, Event, Out, apply, replay, start, yaml};
use serde_json::{Value, json};
use std::collections::VecDeque;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Script = fn(&str, u32, Option<u64>) -> Outcome;

struct Run {
    state: Option<State>,
    log: Vec<scarlett_flow::Record>,
    started: Vec<(String, u32)>,
    delays: Vec<u64>,
    finish: Option<(RunStatus, Vec<String>)>,
}

fn drive(
    source: &str,
    script: Script,
) -> Result<(Run, yaml_graph::Checked), Box<dyn std::error::Error>> {
    drive_with(source, script, false)
}

fn drive_with(
    source: &str,
    script: Script,
    allow_errors: bool,
) -> Result<(Run, yaml_graph::Checked), Box<dyn std::error::Error>> {
    let checked = yaml::load(source)?;
    let mut state = start(checked.clone());
    let mut queue = VecDeque::from([Event::default()]);
    let mut run = Run {
        state: None,
        log: Vec::new(),
        started: Vec::new(),
        delays: Vec::new(),
        finish: None,
    };
    let mut out = Out::default();
    for _ in 0..512 {
        let Some(event) = queue.pop_front() else {
            break;
        };
        (state, out) = apply(state, event, out);
        assert!(
            allow_errors || state.errors().is_empty(),
            "{:?}",
            state.errors()
        );
        run.log.append(&mut out.records);
        for command in out.commands.drain(..) {
            react(&checked, command, &mut queue, &mut run, script)?;
        }
    }
    assert!(queue.is_empty(), "run did not settle");
    run.state = Some(state);
    Ok((run, checked))
}

mod yaml_graph {
    pub type Checked = scarlett_flow::check::CheckedGraph;
}

fn react(
    checked: &yaml_graph::Checked,
    command: Command,
    queue: &mut VecDeque<Event>,
    run: &mut Run,
    script: Script,
) -> TestResult {
    let graph = checked.graph();
    match command {
        Command::Admit { firing, attempt } => queue.push_back(Event::Admitted {
            firing,
            attempt,
            decision: Admission::Admit,
        }),
        Command::Acquire(scope) => queue.push_back(Event::Acquired(scope)),
        Command::Release(_) => {}
        Command::Start {
            firing,
            attempt,
            node,
            config,
            ..
        } => {
            let item = graph.nodes.get(node.as_usize()).ok_or("unknown node")?;
            run.started.push((item.name.clone(), attempt));
            queue.push_back(Event::StepStarted { firing, attempt });
            let outcome = if item.kind == "noop" {
                let mut outcome = Outcome::new(Status::Success, Value::Null);
                outcome.output = config;
                outcome
            } else {
                script(&item.name, attempt, item.timeout_ms)
            };
            queue.push_back(Event::Finished {
                firing,
                attempt,
                outcome,
            });
        }
        Command::Resolve {
            firing,
            attempt,
            groups,
            ..
        } => {
            let choices = groups
                .into_iter()
                .map(|group| Choice {
                    group: group.group,
                    edge: group.candidates.first().map(|candidate| candidate.edge),
                    blocked: false,
                    draw: None,
                    reason: None,
                })
                .collect();
            queue.push_back(Event::Routed {
                firing,
                attempt,
                choices,
            });
        }
        Command::Retry {
            firing,
            attempt,
            delay_ms,
        } => {
            run.delays.push(delay_ms);
            queue.push_back(Event::Elapsed { firing, attempt });
        }
        Command::Finish {
            status, never_ran, ..
        } => {
            let names = never_ran
                .iter()
                .filter_map(|id| graph.nodes.get(id.as_usize()))
                .map(|node| node.name.clone())
                .collect();
            run.finish = Some((status, names));
        }
        other => return Err(format!("unexpected {other:?}").into()),
    }
    Ok(())
}

fn output(run: &Run, checked: &yaml_graph::Checked, name: &str) -> Option<Value> {
    let index = checked.graph().nodes.iter().position(|n| n.name == name)?;
    let id = scarlett_flow::ids::NodeId::new(u32::try_from(index).ok()?);
    run.state
        .as_ref()?
        .result(id)
        .map(|result| result.output.as_ref().clone())
}

fn names(run: &Run) -> Vec<(&str, u32)> {
    run.started
        .iter()
        .map(|(name, attempt)| (name.as_str(), *attempt))
        .collect()
}

fn assert_replays(run: &Run, checked: &yaml_graph::Checked) -> TestResult {
    let restored = replay(checked.clone(), &run.log)?;
    let state = run.state.as_ref().ok_or("no state")?;
    assert!(state.snapshot()? == restored.snapshot()?);
    Ok(())
}

const PIPELINE: &str = "version: scarlett/v1
steps:
  - id: seed
    set: {output: base, value: '20'}
  - id: flaky
    run: fetch
    RETRY
    TIMEOUT
    HANDLER
  - id: done
    set: {output: total, value: '$base + 22'}
  - id: end
    finish: {result: total}
";

fn pipeline(retry: &str, timeout: &str, handler: &str) -> String {
    PIPELINE
        .replace("RETRY", retry)
        .replace("TIMEOUT", timeout)
        .replace("HANDLER", handler)
}

fn fail_until_third(_: &str, attempt: u32, _: Option<u64>) -> Outcome {
    if attempt < 3 {
        Outcome::new(Status::Failure, json!({"code": 41}))
    } else {
        Outcome::new(Status::Success, json!("fetched"))
    }
}

fn always_fail(_: &str, _: u32, _: Option<u64>) -> Outcome {
    Outcome::new(Status::Failure, json!({"code": 41}))
}

fn times_out(_: &str, _: u32, timeout: Option<u64>) -> Outcome {
    assert_eq!(timeout, Some(5_000));
    Outcome::new(Status::TimedOut, json!({"code": 41}))
}

const RETRY3: &str = "retry: {attempts: 3, delay: 100ms, factor: 2, max: 1s}";
const RECOVER: &str = "on_error:
      - id: recover
        set: {output: recovered, value: '$input.output.code + 1'}";

#[test]
fn retry_succeeds_on_the_last_attempt_and_continues() -> TestResult {
    let (run, checked) = drive(&pipeline(RETRY3, "", ""), fail_until_third)?;
    assert_eq!(
        names(&run),
        [
            ("seed", 1),
            ("flaky", 1),
            ("flaky", 2),
            ("flaky", 3),
            ("done", 1),
            ("end", 1)
        ]
    );
    assert_eq!(run.delays, [100, 200]);
    assert_eq!(run.finish, Some((RunStatus::Success, Vec::new())));
    assert_eq!(output(&run, &checked, "flaky"), Some(json!("fetched")));
    assert_eq!(output(&run, &checked, "end"), Some(json!(42)));
    assert_replays(&run, &checked)
}

#[test]
fn retry_exhaustion_without_handler_fails_and_skips_downstream() -> TestResult {
    let (run, checked) = drive(
        &pipeline("retry: {attempts: 2, delay: 1s}", "", ""),
        always_fail,
    )?;
    assert_eq!(names(&run), [("seed", 1), ("flaky", 1), ("flaky", 2)]);
    assert_eq!(run.delays, [1_000]);
    assert_eq!(
        run.finish,
        Some((RunStatus::Failed, vec!["done".to_owned(), "end".to_owned()]))
    );
    assert_eq!(output(&run, &checked, "done"), None);
    assert_replays(&run, &checked)
}

#[test]
fn timeout_then_handler_receives_the_error_and_the_workflow_finishes() -> TestResult {
    let (run, checked) = drive(&pipeline("", "timeout: 5s", RECOVER), times_out)?;
    assert_eq!(
        names(&run),
        [
            ("seed", 1),
            ("flaky", 1),
            ("recover", 1),
            ("done", 1),
            ("end", 1)
        ]
    );
    assert_eq!(output(&run, &checked, "recover"), Some(json!(42)));
    assert_eq!(output(&run, &checked, "end"), Some(json!(42)));
    assert_eq!(run.finish, Some((RunStatus::Success, Vec::new())));
    assert_replays(&run, &checked)
}

#[test]
fn a_handled_failure_succeeds_when_the_workflow_has_no_finish_step() -> TestResult {
    let source = "version: scarlett/v1
steps:
  - id: flaky
    run: fetch
    timeout: 5s
    on_error:
      - id: recover
        set: {output: recovered, value: '$input.output.code + 1'}
  - id: done
    set: {output: total, value: '1'}
";
    let (run, checked) = drive(source, times_out)?;
    assert_eq!(names(&run), [("flaky", 1), ("recover", 1), ("done", 1)]);
    assert_eq!(run.finish, Some((RunStatus::Success, Vec::new())));
    assert_eq!(output(&run, &checked, "recover"), Some(json!(42)));
    assert_replays(&run, &checked)
}

#[test]
fn handler_sees_the_timed_out_status() -> TestResult {
    let handler = "on_error:
      - id: recover
        set: {output: recovered, value: '$input.status'}";
    let (run, checked) = drive(&pipeline("", "timeout: 5s", handler), times_out)?;
    assert_eq!(output(&run, &checked, "recover"), Some(json!("timed_out")));
    assert_replays(&run, &checked)
}

#[test]
fn retries_run_before_the_handler() -> TestResult {
    let (run, checked) = drive(&pipeline(RETRY3, "", RECOVER), always_fail)?;
    assert_eq!(
        names(&run),
        [
            ("seed", 1),
            ("flaky", 1),
            ("flaky", 2),
            ("flaky", 3),
            ("recover", 1),
            ("done", 1),
            ("end", 1)
        ]
    );
    assert_eq!(output(&run, &checked, "recover"), Some(json!(42)));
    assert_eq!(output(&run, &checked, "end"), Some(json!(42)));
    assert_replays(&run, &checked)
}

#[test]
fn handler_failure_fails_the_run_and_skips_the_rest_of_the_handler() -> TestResult {
    let handler = "on_error:
      - id: notify
        run: alert
      - id: after_notify
        set: {output: noted, value: '1'}";
    let (run, checked) = drive(&pipeline("", "", handler), always_fail)?;
    assert_eq!(names(&run), [("seed", 1), ("flaky", 1), ("notify", 1)]);
    let Some((RunStatus::Failed, never)) = run.finish.clone() else {
        return Err(format!("unexpected finish {:?}", run.finish).into());
    };
    for name in ["after_notify", "done", "end"] {
        assert!(never.iter().any(|item| item == name), "{name} ran");
    }
    assert_replays(&run, &checked)
}

#[test]
fn a_succeeding_step_skips_its_handler() -> TestResult {
    let (run, checked) = drive(&pipeline("", "timeout: 5s", RECOVER), |_, _, _| {
        Outcome::new(Status::Success, json!("fetched"))
    })?;
    assert_eq!(
        names(&run),
        [("seed", 1), ("flaky", 1), ("done", 1), ("end", 1)]
    );
    assert_eq!(output(&run, &checked, "end"), Some(json!(42)));
    assert_eq!(output(&run, &checked, "recover"), None);
    assert_replays(&run, &checked)
}

#[test]
fn lowering_sets_retry_timeout_and_tolerance_on_the_node() -> TestResult {
    let checked = yaml::load(&pipeline(RETRY3, "timeout: 5s", RECOVER))?;
    let flaky = checked
        .graph()
        .nodes
        .iter()
        .find(|node| node.name == "flaky")
        .ok_or("missing flaky")?;
    assert_eq!(flaky.timeout_ms, Some(5_000));
    assert_eq!(
        (
            flaky.retry.attempts,
            flaky.retry.initial_ms,
            flaky.retry.factor,
            flaky.retry.max_ms
        ),
        (3, 100, 2, 1_000)
    );
    assert!(flaky.tolerates_failure);
    Ok(())
}

fn rejected(source: &str) -> yaml_error::Error {
    match yaml::load(source) {
        Ok(_) => panic!("admitted:\n{source}"),
        Err(error) => error,
    }
}

mod yaml_error {
    pub type Error = scarlett_flow::yaml_guard::Error;
}

#[test]
fn malformed_policies_fail_with_the_step_line() {
    let cases: [(&str, &str); 7] = [
        ("retry: {attempts: 101}", ""),
        ("retry: {attempts: 0}", ""),
        ("", "timeout: 0s"),
        ("", "budget: {timeout: 1s}\n    timeout: 2s"),
        ("", "on_error: []"),
        ("", "on_error: recover"),
        (
            "",
            "on_error:\n      - {id: recover, run: x, on_error: [{id: inner, run: y}]}",
        ),
    ];
    for (retry, extra) in cases {
        let error = rejected(&pipeline(retry, extra, ""));
        assert!((4..=9).contains(&error.line), "{error}");
    }
}

#[test]
fn policies_are_rejected_on_standalone_actions() {
    for action in [
        "retry: {attempts: 2}",
        "timeout: 1s",
        "on_error: [{id: h, run: x}]",
    ] {
        let source = format!(
            "version: scarlett/v1\nsteps:\n  - id: seed\n    set: {{output: base, value: '1'}}\n    {action}\n"
        );
        let error = rejected(&source);
        assert_eq!(error.line, 3, "{error}");
    }
}

fn graph_with(node: &str, extra: &str) -> String {
    format!("nodes:\n  a: {{step: noop}}\n  b: {{step: noop}}\n{node}{extra}")
}

#[test]
fn unknown_node_references_are_rejected_in_every_expression_position() {
    let positions = [
        "  c:\n    step: noop\n    config: ${{ nodes.missing.output }}\n",
        "  c:\n    step: noop\n    if: nodes.missing.status == 'success'\n",
        "  c:\n    run: echo\n    for_each: {items: nodes.missing.output}\n",
        "  c:\n    step: model\n    config: {prompt: 'say ${{ nodes.missing.output }}', input: x}\n",
        "  c:\n    step: noop\n    config: ${{ nodes['missing'].output }}\n",
        "  c:\n    step: noop\n    config: ${{ len([nodes.missing.output]) }}\n",
    ];
    for node in positions {
        let source = graph_with(node, "");
        let error = rejected(&source);
        assert_eq!(error.message, "UnknownNodeReference", "{source}");
        assert_eq!(error.line, 5, "{source}");
    }
    let edges = [
        "  a: {step: noop, next: {to: b, when: nodes.missing.status == 'success'}}\n  b: {step: noop}\n",
        "  a: {step: noop, next: {to: b, map: nodes.missing.output}}\n  b: {step: noop}\n",
        "  a: {step: noop, next: {to: b, rank: nodes.missing.output}}\n  b: {step: noop}\n",
    ];
    for edge in edges {
        let source = format!("nodes:\n{edge}");
        let error = rejected(&source);
        assert_eq!(error.message, "UnknownNodeReference", "{source}");
        assert_eq!(error.line, 2, "{source}");
    }
}

#[test]
fn known_and_dynamic_node_references_are_accepted() -> TestResult {
    let valid = [
        "  c:\n    step: noop\n    config: ${{ nodes.a.output }}\n",
        "  c:\n    step: noop\n    config: ${{ nodes['b'].status }}\n",
        "  c:\n    step: noop\n    if: nodes.a.status == 'success'\n",
        "  c:\n    step: noop\n    config: ${{ nodes[input.name].output }}\n",
        "  c:\n    step: noop\n    config: ${{ len(nodes) }}\n",
        "  c:\n    step: model\n    config: {prompt: 'say ${{ nodes.a.output }}', input: x}\n",
        "  c:\n    step: noop\n    config: ${{ '${{ nodes.missing }}' }}\n",
    ];
    for node in valid {
        let source = graph_with(node, "");
        yaml::load(&source).map_err(|error| format!("{error}\n{source}"))?;
    }
    for edge in [
        "  a: {step: noop, next: {to: b, when: nodes.a.status == 'success'}}\n  b: {step: noop}\n",
        "  a: {step: noop, next: {to: b, map: nodes.a.output}}\n  b: {step: noop}\n",
        "  a: {step: noop, next: {to: b, rank: nodes.b.attempts}}\n  b: {step: noop}\n",
    ] {
        yaml::load(&format!("nodes:\n{edge}"))?;
    }
    Ok(())
}

#[test]
fn step_expressions_reject_unknown_node_references() {
    let source = "version: scarlett/v1
steps:
  - id: seed
    set: {output: base, value: '1'}
  - id: gate
    run: check
    if: nodes.missing.output
";
    let error = rejected(source);
    assert_eq!(error.message, "UnknownNodeReference");
    assert_eq!(error.line, 5);
}

#[test]
fn later_steps_cannot_read_outputs_bound_inside_a_handler() {
    let source = "version: scarlett/v1
steps:
  - id: flaky
    run: fetch
    on_error:
      - id: recover
        set: {output: recovered, value: '1'}
  - id: done
    set: {output: total, value: '$recovered + 1'}
";
    let error = rejected(source);
    assert_eq!(error.message, "unknown output reference");
    assert_eq!(error.line, 8);
}

const FINISH: &str = "  - id: end
    finish: {result: total}
";

fn middle_fails(kind: &str, with_finish: bool) -> String {
    let middle = match kind {
        "run" => {
            "  - id: middle
    run: work
"
        }
        "set" => {
            "  - id: middle
    set: {output: broken, value: '1 / 0'}
"
        }
        _ => {
            "  - id: middle
    together:
      branches:
        - label: left
          steps:
            - id: left_run
              run: work
            - id: left_after
              set: {output: left_value, value: '2'}
        - label: right
          steps:
            - id: right_set
              set: {output: right_value, value: '3'}
"
        }
    };
    let tail = if with_finish { FINISH } else { "" };
    format!(
        "version: scarlett/v1\nsteps:\n  - id: seed\n    set: {{output: base, value: '20'}}\n{middle}  - id: after\n    set: {{output: total, value: '$base + 22'}}\n{tail}"
    )
}

fn assert_unhandled_failure(
    kind: &str,
    with_finish: bool,
    ran: &[&str],
    skipped: &[&str],
) -> TestResult {
    let (run, checked) = drive_with(&middle_fails(kind, with_finish), always_fail, kind == "set")?;
    let started: Vec<&str> = run.started.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(started, ran, "{kind} finish={with_finish}");
    let Some((status, never)) = run.finish.clone() else {
        return Err("run did not finish".into());
    };
    assert_eq!(status, RunStatus::Failed, "{kind} finish={with_finish}");
    for name in skipped {
        assert!(
            never.iter().any(|item| item == name),
            "{name} ran in {kind}"
        );
    }
    assert_eq!(output(&run, &checked, "after"), None);
    assert_replays(&run, &checked)
}

#[test]
fn failed_run_step_stops_later_steps_with_and_without_finish() -> TestResult {
    assert_unhandled_failure("run", true, &["seed", "middle"], &["after", "end"])?;
    assert_unhandled_failure("run", false, &["seed", "middle"], &["after"])
}

#[test]
fn failed_set_step_stops_later_steps_with_and_without_finish() -> TestResult {
    assert_unhandled_failure("set", true, &["seed"], &["after", "end"])?;
    assert_unhandled_failure("set", false, &["seed"], &["after"])
}

#[test]
fn failed_together_branch_stops_later_steps_with_and_without_finish() -> TestResult {
    let ran = ["seed", "middle", "left_run", "right_set"];
    assert_unhandled_failure("together", true, &ran, &["left_after", "after", "end"])?;
    assert_unhandled_failure("together", false, &ran, &["left_after", "after"])
}

fn flow_with(middle: &str, with_finish: bool) -> String {
    let tail = if with_finish { FINISH } else { "" };
    format!(
        "version: scarlett/v1\nsteps:\n  - id: seed\n    set: {{output: base, value: '20'}}\n{middle}  - id: after\n    set: {{output: total, value: '$base + 22'}}\n{tail}"
    )
}

fn fails_bad(name: &str, _: u32, _: Option<u64>) -> Outcome {
    if name == "bad" {
        Outcome::new(Status::Failure, json!({"code": 1}))
    } else {
        Outcome::new(Status::Success, json!("fine"))
    }
}

fn assert_continues(middle: &str, with_finish: bool, label: &str) -> TestResult {
    let (run, checked) = drive(&flow_with(middle, with_finish), fails_bad)?;
    let started: Vec<&str> = run.started.iter().map(|(name, _)| name.as_str()).collect();
    assert!(started.contains(&"after"), "{label} finish={with_finish}: {started:?}");
    let Some((status, never)) = run.finish.clone() else {
        return Err("run did not finish".into());
    };
    assert_eq!(status, RunStatus::Success, "{label} finish={with_finish}: {never:?}");
    assert_eq!(output(&run, &checked, "after"), Some(json!(42)));
    assert_replays(&run, &checked)
}

#[test]
fn a_step_skipped_by_if_lets_the_next_step_run_with_and_without_finish() -> TestResult {
    for middle in [
        "  - id: opt\n    run: echo\n    if: 'false'\n",
        "  - id: opt\n    step: noop\n    config: '${{ nodes.seed.output + 1 }}'\n    if: 'false'\n",
    ] {
        assert_continues(middle, true, middle)?;
        assert_continues(middle, false, middle)?;
    }
    Ok(())
}

#[test]
fn tolerates_failure_lets_the_workflow_continue_with_and_without_finish() -> TestResult {
    let middle = "  - id: bad\n    run: work\n    tolerates_failure: true\n";
    assert_continues(middle, true, "tolerates_failure")?;
    assert_continues(middle, false, "tolerates_failure")
}

#[test]
fn tolerates_failure_with_an_on_error_handler_keeps_the_guarded_edge() -> TestResult {
    let middle = "  - id: bad\n    run: work\n    tolerates_failure: true\n    on_error:\n      - id: handler\n        set: {output: handled, value: '1'}\n";
    let (run, _) = drive(&flow_with(middle, true), fails_bad)?;
    let started: Vec<&str> = run.started.iter().map(|(name, _)| name.as_str()).collect();
    assert!(started.contains(&"handler"), "{started:?}");
    assert!(started.contains(&"after"), "{started:?}");
    Ok(())
}

#[test]
fn retry_timeout_and_on_error_are_rejected_on_steps_that_are_not_actions() {
    for extra in [
        "retry: {attempts: 2}",
        "timeout: 1s",
        "on_error: [{id: h, run: x}]",
    ] {
        for step in [
            format!("  - id: plain\n    step: noop\n    {extra}\n"),
            format!("  - id: plain\n    {extra}\n"),
        ] {
            let error = rejected(&flow_with(&step, false));
            assert!(
                error.to_string().contains("apply only to run or engine steps"),
                "{error}"
            );
        }
    }
}

#[test]
fn choose_workflows_name_themselves_when_rejecting_policies() {
    let source = "version: scarlett/v1\nsteps:\n  - id: seed\n    run: x\n    retry: {attempts: 2}\n  - id: pick\n    choose:\n      - when: 'true'\n        steps:\n          - id: end\n            finish: {result: seed}\n";
    let error = rejected(source);
    assert!(error.to_string().contains("in workflows that use choose"), "{error}");
}

#[test]
fn a_handler_cannot_start_with_ask() {
    let middle = "  - id: bad\n    run: work\n    on_error:\n      - id: question\n        ask: {question: why, output: reply}\n";
    let error = rejected(&flow_with(middle, false));
    assert!(error.to_string().contains("handler steps cannot declare"), "{error}");
    assert!(error.to_string().contains("ask"), "{error}");
}

#[test]
fn references_to_fan_out_copies_literal_hash_names_and_spliced_nodes_are_accepted() -> TestResult {
    let sources = [
        "nodes:\n  a:\n    step: noop\n    for_each: {items: '[1]'}\n    next: body\n  body: {step: noop}\n  c:\n    step: noop\n    config: \"${{ nodes['body#0'].output }}\"\n",
        "nodes:\n  a: {step: noop}\n  'a#1': {step: noop}\n  c:\n    step: noop\n    config: \"${{ nodes['a#1'].output }}\"\n",
        "nodes:\n  a: {step: noop, splice: append}\n  c:\n    step: noop\n    config: ${{ nodes.added.output }}\n",
    ];
    for source in sources {
        yaml::load(source).map_err(|error| format!("{error}\n{source}"))?;
    }
    Ok(())
}

#[test]
fn a_failing_set_before_choose_stops_the_steps_after_it() -> TestResult {
    let source = "version: scarlett/v1\nsteps:\n  - id: seed\n    set: {output: base, value: '20'}\n  - id: bad\n    set: {output: broken, value: '1 / 0'}\n  - id: after\n    set: {output: total, value: '$base + 22'}\n  - id: pick\n    choose:\n      branches:\n        - when: '$total > 1'\n          steps:\n            - id: high\n              set: {output: code, value: '3'}\n            - id: finish_high\n              finish: {result: code}\n      otherwise: fallback\n  - id: fallback\n    set: {output: other, value: '1'}\n  - id: done\n    finish: {result: other}\n";
    let (run, _) = drive_with(source, always_fail, true)?;
    let started: Vec<&str> = run.started.iter().map(|(name, _)| name.as_str()).collect();
    assert!(!started.contains(&"after"), "{started:?}");
    let Some((status, _)) = run.finish.clone() else {
        return Err("run did not finish".into());
    };
    assert_eq!(status, RunStatus::Failed);
    Ok(())
}
