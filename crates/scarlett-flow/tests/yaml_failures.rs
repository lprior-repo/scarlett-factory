use scarlett_flow::check::CheckedGraph;
use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, State, Status};
use scarlett_flow::ids::NodeId;
use scarlett_flow::{Command, Event, Out, Record, apply, replay, start, yaml};
use serde_json::Value;
use std::collections::VecDeque;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Run {
    state: State,
    started: Vec<String>,
    finish: Option<(RunStatus, Vec<String>)>,
}

fn react(
    state: &State,
    command: Command,
    queue: &mut VecDeque<Event>,
    started: &mut Vec<String>,
    finish: &mut Option<(RunStatus, Vec<String>)>,
) -> TestResult {
    let graph = state.live().graph();
    match command {
        Command::Admit { firing, attempt } => queue.push_back(Event::Admitted {
            firing,
            attempt,
            decision: Admission::Admit,
        }),
        Command::Acquire(scope) => queue.push_back(Event::Acquired(scope)),
        Command::Release(_) => {}
        Command::Control { .. } => {}
        Command::Start {
            firing,
            attempt,
            node,
            config,
            ..
        } => {
            let item = graph.nodes.get(node.as_usize()).ok_or("unknown node")?;
            started.push(item.name.clone());
            queue.push_back(Event::StepStarted { firing, attempt });
            let mut outcome = Outcome::new(Status::Success, Value::Null);
            outcome.output = config;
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
        Command::Finish {
            status, never_ran, ..
        } => {
            let names = never_ran
                .iter()
                .filter_map(|id| graph.nodes.get(id.as_usize()))
                .map(|node| node.name.clone())
                .collect();
            *finish = Some((status, names));
        }
        other => return Err(format!("unexpected {other:?}").into()),
    }
    Ok(())
}

fn drive(source: &str) -> Result<(Run, CheckedGraph, Vec<Record>), Box<dyn std::error::Error>> {
    let checked = yaml::load(source)?;
    let mut state = start(checked.clone());
    let mut queue = VecDeque::from([Event::default()]);
    let mut started = Vec::new();
    let mut finish = None;
    let mut log = Vec::new();
    let mut out = Out::default();
    for _ in 0..1024 {
        let Some(event) = queue.pop_front() else {
            break;
        };
        (state, out) = apply(state, event, out);
        log.append(&mut out.records);
        for command in out.commands.drain(..) {
            react(&state, command, &mut queue, &mut started, &mut finish)?;
        }
    }
    assert!(queue.is_empty(), "run did not settle");
    Ok((
        Run {
            state,
            started,
            finish,
        },
        checked,
        log,
    ))
}

fn output(run: &Run, checked: &CheckedGraph, name: &str) -> Option<Value> {
    let index = checked.graph().nodes.iter().position(|n| n.name == name)?;
    let id = NodeId::new(u32::try_from(index).ok()?);
    run.state
        .result(id)
        .map(|result| result.output.as_ref().clone())
}

fn assert_failed_and_stopped(source: &str, ran: &[&str], never: &[&str], label: &str) -> TestResult {
    let (run, checked, log) = drive(source)?;
    assert_eq!(run.started, ran, "{label}");
    let Some((status, skipped)) = run.finish.clone() else {
        return Err(format!("{label}: run did not finish").into());
    };
    assert_eq!(status, RunStatus::Failed, "{label}");
    for name in never {
        assert!(
            skipped.iter().any(|item| item == name),
            "{label}: {name} was not skipped: {skipped:?}"
        );
        assert_eq!(output(&run, &checked, name), None, "{label}: {name}");
    }
    let restored = replay(checked.clone(), &log)?;
    assert!(run.state.snapshot()? == restored.snapshot()?, "{label}");
    Ok(())
}

const FAILURES: [(&str, &str); 3] = [
    ("division by zero", "1 / 0"),
    ("missing field in arithmetic", "{''present'': 1}.absent + 1"),
    ("wrong type", "$base * ''text''"),
];

fn flat(bad: &str, with_finish: bool) -> String {
    let tail = if with_finish {
        "  - id: end\n    finish: {result: total}\n"
    } else {
        ""
    };
    format!(
        "version: scarlett/v1\nsteps:\n  - id: seed\n    set: {{output: base, value: '20'}}\n  - id: middle\n    set: {{output: broken, value: '{bad}'}}\n  - id: after\n    set: {{output: total, value: '$base + 22'}}\n{tail}"
    )
}

fn split(bad: &str, with_finish: bool) -> String {
    let tail = if with_finish {
        "  - id: end\n    finish: {result: total}\n"
    } else {
        ""
    };
    format!(
        "version: scarlett/v1\nsteps:\n  - id: seed\n    set: {{output: base, value: '20'}}\n  - id: fork\n    together:\n      branches:\n        - label: bad\n          steps:\n            - id: broken\n              set: {{output: broken, value: '{bad}'}}\n            - id: broken_after\n              set: {{output: later, value: '$broken + 1'}}\n        - label: good\n          steps:\n            - id: fine\n              set: {{output: fine, value: '3'}}\n  - id: after\n    set: {{output: total, value: '$base + 22'}}\n{tail}"
    )
}

#[test]
fn a_failing_set_expression_stops_later_steps() -> TestResult {
    for (label, bad) in FAILURES {
        assert_failed_and_stopped(
            &flat(bad, true),
            &["seed"],
            &["after", "end"],
            label,
        )?;
        assert_failed_and_stopped(&flat(bad, false), &["seed"], &["after"], label)?;
    }
    Ok(())
}

#[test]
fn a_failing_set_expression_inside_together_stops_its_branch_and_the_join() -> TestResult {
    for (label, bad) in FAILURES {
        let ran = ["seed", "fork", "fine"];
        assert_failed_and_stopped(&split(bad, true), &ran, &["broken_after", "after", "end"], label)?;
        assert_failed_and_stopped(&split(bad, false), &ran, &["broken_after", "after"], label)?;
    }
    Ok(())
}

fn loop_step(kind: &str, bad: &str) -> String {
    match kind {
        "for_each" => format!(
            "  - id: loop\n    for_each:\n      items: '[1, 2]'\n      max_items: 2\n      concurrency: 1\n      value: '{bad}'\n      output: result\n"
        ),
        "reduce" => format!(
            "  - id: loop\n    reduce:\n      items: '[1, 2]'\n      max_items: 2\n      initial: 0\n      value: '{bad}'\n      output: result\n"
        ),
        _ => format!(
            "  - id: loop\n    repeat:\n      initial: 1\n      value: '{bad}'\n      until: 'acc >= 100'\n      max_iterations: 3\n      output: result\n"
        ),
    }
}

fn looped(kind: &str, with_finish: bool) -> String {
    let tail = if with_finish {
        "  - id: end\n    finish: {result: total}\n"
    } else {
        ""
    };
    format!(
        "version: scarlett/v1\nsteps:\n  - id: seed\n    set: {{output: base, value: '20'}}\n{}  - id: after\n    set: {{output: total, value: '$base + 22'}}\n{tail}",
        loop_step(kind, "1 / 0")
    )
}

#[test]
fn a_failing_loop_body_stops_later_steps_with_and_without_finish() -> TestResult {
    for kind in ["for_each", "reduce", "repeat"] {
        let (run, checked, log) = drive(&looped(kind, true))?;
        assert!(
            !run.started.iter().any(|name| name == "after" || name == "end"),
            "{kind}: {:?}",
            run.started
        );
        assert_eq!(
            run.finish.as_ref().map(|(status, _)| *status),
            Some(RunStatus::Failed),
            "{kind} with finish"
        );
        assert!(run.state.snapshot()? == replay(checked, &log)?.snapshot()?);
        let (run, checked, log) = drive(&looped(kind, false))?;
        assert!(
            !run.started.iter().any(|name| name == "after"),
            "{kind}: {:?}",
            run.started
        );
        assert_eq!(
            run.finish.as_ref().map(|(status, _)| *status),
            Some(RunStatus::Failed),
            "{kind} without finish"
        );
        assert!(run.state.snapshot()? == replay(checked, &log)?.snapshot()?);
    }
    Ok(())
}

fn rejected(source: &str) -> scarlett_flow::yaml_guard::Error {
    match yaml::load(source) {
        Ok(_) => panic!("admitted:\n{source}"),
        Err(error) => error,
    }
}

const FANOUT: &str = "nodes:\n  a: {step: noop}\n  f: {run: echo, for_each: {items: '[1, 2]'}}\n";

#[test]
fn fanout_instance_references_need_a_declared_fanout_node() -> TestResult {
    for reference in ["nodes['f#0'].output", "nodes['f#1'].status"] {
        let source = format!("{FANOUT}  c:\n    step: noop\n    config: ${{{{ {reference} }}}}\n");
        yaml::load(&source).map_err(|error| format!("{error}\n{source}"))?;
    }
    for reference in ["nodes['a#0'].output", "nodes['ghost#0'].output", "nodes['#0'].status"] {
        let source = format!("{FANOUT}  c:\n    step: noop\n    config: ${{{{ {reference} }}}}\n");
        let error = rejected(&source);
        assert_eq!(error.message, "UnknownNodeReference", "{reference}");
        assert_eq!(error.line, 5, "{reference}");
    }
    Ok(())
}

#[test]
fn policies_inside_choose_branches_are_rejected_with_a_located_error() {
    for policy in [
        "retry: {attempts: 2}",
        "timeout: 1s",
        "on_error: [{id: h, set: {output: o, value: '1'}}]",
    ] {
        let source = format!(
            "version: scarlett/v1\nsteps:\n  - id: score\n    set: {{output: score, value: '1'}}\n  - id: route\n    choose:\n      branches:\n        - when: '$score > 0'\n          steps:\n            - id: high\n              set: {{output: tier, value: '3'}}\n              {policy}\n            - id: end\n              finish: {{result: tier}}\n      otherwise: fallback\n  - id: fallback\n    set: {{output: tier2, value: '1'}}\n  - id: done\n    finish: {{result: tier2}}\n"
        );
        let error = rejected(&source);
        assert_eq!(
            error.message,
            "retry, timeout and on_error are not supported in workflows that use choose",
            "{policy}"
        );
        assert!((10..=12).contains(&error.line), "{policy}: {error}");
    }
}
