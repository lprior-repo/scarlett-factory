use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::{collections::BTreeMap, rc::Rc};

fn checked_graph() -> Result<CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("step")];
    graph.nodes[0].retry = Retry {
        attempts: 4,
        initial_ms: 7,
        factor: 3,
        max_ms: 40,
        classes: vec!["transient".to_owned()],
        accept_partial: false,
        on_failure: false,
        on_timeout: false,
        jitter: true,
    };
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn start_event() -> Event {
    Event::Started {
        context: Rc::new(json!({"request": "class-timing"})),
        entry: None,
        execution: 1,
        max_executions: 1,
    }
}

fn failure(attempt: u32, class: &str) -> Outcome {
    let mut outcome = Outcome::new(Status::Failure, json!({"attempt": attempt, "class": class}));
    outcome.class = Some(class.to_owned());
    outcome
        .kv
        .insert(format!("attempt_{attempt}"), json!(attempt));
    outcome
}

fn admit(state: State, firing: FiringId, attempt: u32) -> Result<(State, Out), String> {
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let starts = out
        .commands
        .iter()
        .filter(|command| {
            matches!(command, Command::Start { firing: id, attempt: actual, .. } if *id == firing && *actual == attempt)
        })
        .count();
    if starts != 1 {
        return Err(format!("attempt {attempt} emitted {starts} starts"));
    }
    Ok((state, out))
}

#[test]
fn class_filtered_retry_timing_caps_and_preserves_only_final_result() -> Result<(), String> {
    let (state, out) = apply(start(checked_graph()?), start_event(), Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let firing = match out.commands.as_slice() {
        [
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            },
        ] => *firing,
        _ => return Err("entry admission did not request attempt 1".to_owned()),
    };

    let mut state = state;
    for (attempt, delay_ms) in [(1, 7), (2, 21), (3, 40)] {
        let (next, out) = admit(state, firing, attempt)?;
        assert!(out.commands.iter().any(
            |command| matches!(command, Command::Start { firing: id, attempt: actual, .. } if *id == firing && *actual == attempt),
        ));
        let (next, out) = apply(next, Event::StepStarted { firing, attempt }, Out::default());
        assert!(out.commands.is_empty());
        let outcome = failure(attempt, "transient");
        let (next, out) = apply(
            next,
            Event::Finished {
                firing,
                attempt,
                outcome: failure(attempt, "transient"),
            },
            Out::default(),
        );
        assert_eq!(
            out.records,
            vec![Record::Host(Event::Finished {
                firing,
                attempt,
                outcome,
            })]
        );
        assert_eq!(
            out.commands,
            vec![Command::Retry {
                firing,
                attempt,
                delay_ms,
            }]
        );
        let (next, out) = apply(next, Event::Elapsed { firing, attempt }, Out::default());
        assert_eq!(
            out.commands,
            vec![Command::Admit {
                firing: Some(firing),
                attempt: attempt + 1,
            }]
        );
        state = next;
    }

    let (state, out) = admit(state, firing, 4)?;
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing: id, attempt: 4, .. } if *id == firing),
    ));
    let (state, out) = apply(
        state,
        Event::StepStarted { firing, attempt: 4 },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    let final_outcome = failure(4, "permanent");
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 4,
            outcome: failure(4, "permanent"),
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Finished {
            firing,
            attempt: 4,
            outcome: final_outcome,
        })]
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing,
            attempt: 4,
            groups: Vec::new(),
            restart_allowed: false,
        }]
    );
    assert_eq!(
        state.result(NodeId::new(0)),
        Some(&NodeResult {
            status: Status::Failure,
            output: Rc::new(json!({"attempt": 4, "class": "permanent"})),
            generation: 0,
            attempts: 4,
        })
    );
    assert_eq!(
        state.kv(),
        &BTreeMap::from([("attempt_4".to_owned(), json!(4))])
    );

    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 4,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Routed {
            firing,
            attempt: 4,
            choices: Vec::new(),
        })]
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: RunStatus::Failed,
                restart: None,
                never_ran: Vec::new(),
            },
        ]
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(state.errors().is_empty());
    Ok(())
}

#[test]
fn unmatched_timeout_class_does_not_retry_when_timeout_retries_are_disabled() -> Result<(), String>
{
    let (state, out) = apply(start(checked_graph()?), start_event(), Out::default());
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let firing = match out.commands.as_slice() {
        [
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            },
        ] => *firing,
        _ => return Err("entry admission did not request attempt 1".to_owned()),
    };
    let (state, out) = admit(state, firing, 1)?;
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing: id, attempt: 1, .. } if *id == firing),
    ));
    let (state, out) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    let mut outcome = Outcome::new(Status::TimedOut, json!({"attempt": 1, "class": "deadline"}));
    outcome.class = Some("deadline".to_owned());
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
        Out::default(),
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Retry { .. }))
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing,
            attempt: 1,
            groups: Vec::new(),
            restart_allowed: false,
        }]
    );
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::TimedOut)
    );
    Ok(())
}


#[test]
fn duplicate_step_started_submission_is_ignored() -> Result<(), String> {
    let (state, out) = apply(start(checked_graph()?), start_event(), Out::default());
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let firing = match out.commands.as_slice() {
        [Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }] => *firing,
        _ => return Err("entry admission did not request attempt 1".to_owned()),
    };
    let (state, out) = admit(state, firing, 1)?;
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing: id, attempt: 1, .. } if *id == firing),
    ));
    let (state, out) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    let (_, out) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    Ok(())
}
