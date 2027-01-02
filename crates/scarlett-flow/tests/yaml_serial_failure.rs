use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::{Command, Event, Out, Record, apply, replay, start, yaml};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::rc::Rc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn source(tolerates: bool) -> String {
    format!(
        "entry: collect\nfinish: sink\nnodes:\n  collect:\n    step: noop\n    tolerates_failure: {tolerates}\n    for_each: {{items: [1, 2, 3], parallel: false, max_iterations: 3}}\n    config: {{v: \"${{{{ item }}}}\"}}\n    next: sink\n  sink:\n    step: noop\n    config: {{published: \"${{{{ nodes.collect.output }}}}\"}}\n"
    )
}

struct Observed {
    started: Vec<Value>,
    sink: Option<Value>,
    status: RunStatus,
}

fn run(tolerates: bool) -> Result<Observed, Box<dyn std::error::Error>> {
    run_status(tolerates, Status::Failure)
}

fn run_status(tolerates: bool, middle: Status) -> Result<Observed, Box<dyn std::error::Error>> {
    let checked = yaml::load(&source(tolerates))?;
    let mut state = start(checked.clone());
    let mut events = VecDeque::from([Event::Started {
        context: Rc::new(json!({"input": null})),
        entry: None,
        execution: 1,
        max_executions: 1,
    }]);
    let mut out = Out::default();
    let mut log: Vec<Record> = Vec::new();
    let mut started = Vec::new();
    let mut sink = None;
    while let Some(event) = events.pop_front() {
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
                Command::Release(_) => {}
                Command::Start {
                    firing,
                    node,
                    attempt,
                    config,
                    ..
                } => {
                    let name = state.live().graph().nodes[node.as_usize()].name.clone();
                    let mut status = Status::Success;
                    if let Some(v) = config.get("v") {
                        started.push(v.clone());
                        if *v == json!(2) {
                            status = middle;
                        }
                    }
                    if name == "sink" {
                        sink = config.get("published").cloned();
                    }
                    events.push_back(Event::StepStarted { firing, attempt });
                    events.push_back(Event::Finished {
                        firing,
                        attempt,
                        outcome: Outcome::new(status, Rc::unwrap_or_clone(config)),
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
                    events.push_back(Event::Routed {
                        firing,
                        attempt,
                        choices,
                    });
                }
                Command::Finish { .. } => {}
                other => return Err(format!("unexpected command {other:?}").into()),
            }
        }
    }
    assert!(state.finished());
    let replayed = replay(checked, &log).map_err(|error| format!("{error:?}"))?;
    assert_eq!(state.snapshot()?, replayed.snapshot()?);
    Ok(Observed {
        started,
        sink,
        status: state.status(),
    })
}

#[test]
fn tolerated_failure_continues_with_an_explicit_failed_entry() -> TestResult {
    let observed = run(true)?;
    assert_eq!(observed.started, vec![json!(1), json!(2), json!(3)]);
    assert_eq!(observed.status, RunStatus::Success);
    assert_eq!(
        observed.sink,
        Some(json!([
            {"v": 1},
            {"status": "failure", "output": {"v": 2}},
            {"v": 3}
        ]))
    );
    Ok(())
}

fn timeout_source(timed_out: Value, retries: Option<u32>) -> String {
    let retry = retries
        .map(|attempts| format!("    retry: {{attempts: {attempts}}}\n"))
        .unwrap_or_default();
    format!(
        "entry: collect\nfinish: sink\nnodes:\n  collect:\n    step: noop\n{retry}    tolerates_failure: true\n    for_each: {{items: [1, 2, 3], parallel: false, max_iterations: 3}}\n    config: {{v: \"${{{{ item }}}}\"}}\n    next: sink\n  sink:\n    step: noop\n    config: {{published: \"${{{{ nodes.collect.output }}}}\"}}\n"
    )
}

fn run_timed_out(
    timed_out: Value,
    retries: Option<u32>,
) -> Result<Observed, Box<dyn std::error::Error>> {
    let checked = yaml::load(&timeout_source(timed_out.clone(), retries))?;
    let mut state = start(checked.clone());
    let mut events = VecDeque::from([Event::Started {
        context: Rc::new(json!({"input": null})),
        entry: None,
        execution: 1,
        max_executions: 1,
    }]);
    let mut out = Out::default();
    let mut log: Vec<Record> = Vec::new();
    let mut started = Vec::new();
    let mut sink = None;
    while let Some(event) = events.pop_front() {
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
                Command::Release(_) => {}
                Command::Start {
                    firing,
                    node,
                    attempt,
                    config,
                    ..
                } => {
                    let name = state.live().graph().nodes[node.as_usize()].name.clone();
                    let mut status = Status::Success;
                    if let Some(v) = config.get("v") {
                        started.push(v.clone());
                        if *v == timed_out {
                            status = Status::TimedOut;
                        }
                    }
                    if name == "sink" {
                        sink = config.get("published").cloned();
                    }
                    events.push_back(Event::StepStarted { firing, attempt });
                    events.push_back(Event::Finished {
                        firing,
                        attempt,
                        outcome: Outcome::new(status, Rc::unwrap_or_clone(config)),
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
                    events.push_back(Event::Routed {
                        firing,
                        attempt,
                        choices,
                    });
                }
                Command::Retry {
                    firing, attempt, ..
                } => events.push_back(Event::Elapsed { firing, attempt }),
                Command::Finish { .. } => {}
                other => return Err(format!("unexpected command {other:?}").into()),
            }
        }
    }
    assert!(state.finished());
    let replayed = replay(checked, &log).map_err(|error| format!("{error:?}"))?;
    assert_eq!(state.snapshot()?, replayed.snapshot()?);
    Ok(Observed {
        started,
        sink,
        status: state.status(),
    })
}

#[test]
fn tolerated_timeout_continues_with_a_timed_out_entry() -> TestResult {
    let observed = run_timed_out(json!(1), None)?;
    assert_eq!(observed.started, vec![json!(1), json!(2), json!(3)]);
    assert_eq!(observed.status, RunStatus::Success);
    assert_eq!(
        observed.sink,
        Some(json!([
            {"status": "timed_out", "output": {"v": 1}},
            {"v": 2},
            {"v": 3}
        ]))
    );
    Ok(())
}

#[test]
fn tolerated_timeout_after_retries_exhausted_continues() -> TestResult {
    let observed = run_timed_out(json!(2), Some(3))?;
    assert_eq!(
        observed.started,
        vec![json!(1), json!(2), json!(2), json!(2), json!(3)]
    );
    assert_eq!(observed.status, RunStatus::Success);
    assert_eq!(
        observed.sink,
        Some(json!([
            {"v": 1},
            {"status": "timed_out", "output": {"v": 2}},
            {"v": 3}
        ]))
    );
    Ok(())
}

#[test]
fn untolerated_failure_fails_the_run_and_stops_the_loop() -> TestResult {
    let observed = run(false)?;
    assert_eq!(observed.started, vec![json!(1), json!(2)]);
    assert_eq!(observed.status, RunStatus::Failed);
    assert_eq!(observed.sink, None);
    Ok(())
}

#[test]
fn untolerated_non_success_fails_instead_of_silently_stopping_the_loop() -> TestResult {
    for status in [Status::Skipped, Status::Cancelled] {
        let observed = run_status(false, status)?;
        assert_eq!(observed.started, vec![json!(1), json!(2)]);
        assert_eq!(observed.status, RunStatus::Failed, "{}", status.as_str());
        assert_eq!(observed.sink, None);
    }
    Ok(())
}

#[test]
fn tolerated_non_success_continues_with_its_status_and_output() -> TestResult {
    for status in [Status::Skipped, Status::Cancelled] {
        let observed = run_status(true, status)?;
        assert_eq!(observed.started, vec![json!(1), json!(2), json!(3)]);
        assert_eq!(observed.status, RunStatus::Success);
        assert_eq!(
            observed.sink,
            Some(json!([
                {"v": 1},
                {"status": status.as_str(), "output": {"v": 2}},
                {"v": 3}
            ]))
        );
    }
    Ok(())
}
