use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph(attempts: u32, classes: Vec<&str>, accept_partial: bool) -> Result<CheckedGraph, String> {
    let class_only = !classes.is_empty();
    let mut node = Node::new("step");
    node.config = Rc::new(json!({"attempt": "${{ attempt }}"}));
    node.retry = Retry {
        attempts,
        initial_ms: 10,
        factor: 3,
        max_ms: 20,
        classes: classes.into_iter().map(str::to_owned).collect(),
        accept_partial,
        on_failure: !class_only,
        on_timeout: !class_only,
        jitter: true,
    };
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {} issues", issues.len()))
}

fn timeout_only_graph() -> Result<CheckedGraph, String> {
    let mut node = Node::new("step");
    node.retry = Retry {
        attempts: 3,
        initial_ms: 10,
        factor: 3,
        max_ms: 20,
        classes: Vec::new(),
        accept_partial: false,
        on_failure: false,
        on_timeout: true,
        jitter: true,
    };
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {} issues", issues.len()))
}

fn begin(checked: CheckedGraph) -> Result<(State, FiringId), String> {
    let (state, out) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    if out.commands
        != [Command::Admit {
            firing: None,
            attempt: 0,
        }]
    {
        return Err("run admission command mismatch".to_owned());
    }
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let Some(Command::Admit {
        firing: Some(firing),
        attempt: 1,
    }) = out.commands.first()
    else {
        return Err("entry admission command mismatch".to_owned());
    };
    Ok((state, *firing))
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
    if !out.commands.iter().any(|command| matches!(command, Command::Start { firing: id, attempt: a, .. } if *id == firing && *a == attempt)) {
        return Err(format!("attempt {attempt} was not started"));
    }
    Ok((state, out))
}

fn failure(class: &str, attempt: u32) -> Outcome {
    let mut outcome = Outcome::new(Status::Failure, json!({"attempt": attempt}));
    outcome.class = Some(class.to_owned());
    outcome
}

fn timeout(attempt: u32) -> Outcome {
    Outcome::new(Status::TimedOut, json!({"attempt": attempt}))
}

fn timeout_with_class(attempt: u32, class: &str) -> Outcome {
    let mut outcome = timeout(attempt);
    outcome.class = Some(class.to_owned());
    outcome
}

fn started(state: State, firing: FiringId, attempt: u32) -> State {
    apply(
        state,
        Event::StepStarted { firing, attempt },
        Out::default(),
    )
    .0
}

fn finish_attempt(state: State, firing: FiringId, attempt: u32, outcome: Outcome) -> (State, Out) {
    let state = started(state, firing, attempt);
    apply(
        state,
        Event::Finished {
            firing,
            attempt,
            outcome,
        },
        Out::default(),
    )
}

#[test]
fn unmatched_class_on_first_attempt_does_not_retry() -> Result<(), String> {
    let (state, firing) = begin(graph(3, vec!["exit_status:75"], false)?)?;
    let (state, _) = admit(state, firing, 1)?;
    let state = started(state, firing, 1);
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: failure("exit_status:74", 1),
        },
        Out::default(),
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Retry { .. }))
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, attempt: 1, .. } if *id == firing)));
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));
    assert!(out.records.iter().any(|record| matches!(record, Record::Host(Event::Routed { firing: id, attempt: 1, .. }) if *id == firing)));
    Ok(())
}

#[test]
fn retry_class_retries_exit_status_75_but_not_other_failure() -> Result<(), String> {
    let (state, firing) = begin(graph(3, vec!["exit_status:75"], false)?)?;
    let (state, _) = admit(state, firing, 1)?;
    let state = started(state, firing, 1);
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: failure("exit_status:75", 1),
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 10
        }]
    );
    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 1 }, Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2
        }]
    );
    let (state, _) = admit(state, firing, 2)?;
    let state = started(state, firing, 2);
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 2,
            outcome: failure("exit_status:74", 2),
        },
        Out::default(),
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Retry { .. }))
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, attempt: 2, .. } if *id == firing)));
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 2,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));
    assert!(out.records.iter().any(|record| matches!(record, Record::Host(Event::Routed { firing: id, attempt: 2, choices }) if *id == firing && choices.is_empty())));
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Error(_)))
    );
    Ok(())
}

#[test]
fn retry_delay_is_capped_after_multiple_attempts() -> Result<(), String> {
    let (mut state, firing) = begin(graph(4, Vec::new(), true)?)?;
    for attempt in 1..=3 {
        let (next, _) = admit(state, firing, attempt)?;
        state = started(next, firing, attempt);
        let (next, out) = apply(
            state,
            Event::Finished {
                firing,
                attempt,
                outcome: failure("temporary", attempt),
            },
            Out::default(),
        );
        state = next;
        assert_eq!(
            out.commands,
            vec![Command::Retry {
                firing,
                attempt,
                delay_ms: if attempt == 1 { 10 } else { 20 }
            }]
        );
        let (next, out) = apply(state, Event::Elapsed { firing, attempt }, Out::default());
        assert_eq!(
            out.commands,
            vec![Command::Admit {
                firing: Some(firing),
                attempt: attempt + 1
            }]
        );
        state = next;
    }
    let (state, _) = admit(state, firing, 4)?;
    let state = started(state, firing, 4);
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 4,
            outcome: failure("temporary", 4),
        },
        Out::default(),
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Retry { .. }))
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, attempt: 4, .. } if *id == firing)));
    let (_, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 4,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Host(Event::Routed { firing: id, attempt: 4, choices }) if *id == firing && choices.is_empty())));
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Error(_)))
    );
    Ok(())
}

#[test]
fn elapsed_readmits_with_attempt_specific_settings() -> Result<(), String> {
    let (state, firing) = begin(graph(2, Vec::new(), false)?)?;
    let (state, out) = admit(state, firing, 1)?;
    let config = out.commands.iter().find_map(|command| match command {
        Command::Start { config, .. } => Some(config),
        _ => None,
    });
    assert!(matches!(config, Some(config) if **config == json!({"attempt": 1})));
    let state = started(state, firing, 1);
    let (state, _) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: failure("temporary", 1),
        },
        Out::default(),
    );
    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 1 }, Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2
        }]
    );
    let (_, out) = admit(state, firing, 2)?;
    let config = out.commands.iter().find_map(|command| match command {
        Command::Start { config, .. } => Some(config),
        _ => None,
    });
    assert!(matches!(config, Some(config) if **config == json!({"attempt": 2})));
    Ok(())
}

#[test]
fn cancellation_during_retry_prevents_elapsed_readmission() -> Result<(), String> {
    let (state, firing) = begin(graph(3, Vec::new(), false)?)?;
    let (state, _) = admit(state, firing, 1)?;
    let state = started(state, firing, 1);
    let (state, _) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: failure("temporary", 1),
        },
        Out::default(),
    );
    let (state, out) = apply(state, Event::Cancel(Target::Root), Out::default());
    let resolve = out
        .commands
        .iter()
        .find(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == firing));
    assert!(resolve.is_some());
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            ..
        }
    )));
    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 1 }, Out::default());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(out.commands.is_empty());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Elapsed { firing, attempt: 1 })]
    );
    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 1 }, Out::default());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(out.commands.is_empty());
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Elapsed { firing, attempt: 1 }),
            Record::Error(ErrorKind::AfterFinish),
        ]
    );
    Ok(())
}

#[test]
fn timeout_only_retry_filter_rejects_failure_then_retries_timeout() -> Result<(), String> {
    let (state, firing) = begin(timeout_only_graph()?)?;
    let (state, _) = admit(state, firing, 1)?;
    let (state, out) = finish_attempt(state, firing, 1, failure("temporary", 1));
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Retry { .. }))
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, attempt: 1, .. } if *id == firing)));
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));

    let (state, firing) = begin(timeout_only_graph()?)?;
    let (state, _) = admit(state, firing, 1)?;
    let (state, out) = finish_attempt(state, firing, 1, timeout(1));
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 10
        }]
    );
    assert_eq!(state.result(NodeId::new(0)), None);
    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 1 }, Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2
        }]
    );
    let (state, _) = admit(state, firing, 2)?;
    let (state, out) = finish_attempt(state, firing, 2, timeout(2));
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 2,
            delay_ms: 20
        }]
    );
    assert_eq!(state.result(NodeId::new(0)), None);
    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 2 }, Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 3
        }]
    );
    let (state, _) = admit(state, firing, 3)?;
    let (state, out) = finish_attempt(state, firing, 3, timeout(3));
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Retry { .. }))
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, attempt: 3, .. } if *id == firing)));
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::TimedOut)
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 3,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));
    assert!(out.records.iter().any(|record| matches!(record, Record::Host(Event::Routed { firing: id, attempt: 3, choices }) if *id == firing && choices.is_empty())));
    Ok(())
}

#[test]
fn class_only_retry_rejects_unmatched_timeout_and_accepts_matching_timeout() -> Result<(), String> {
    let (state, firing) = begin(graph(3, vec!["timeout"], false)?)?;
    let (state, _) = admit(state, firing, 1)?;
    let (state, out) = finish_attempt(state, firing, 1, timeout(1));
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Retry { .. }))
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, attempt: 1, .. } if *id == firing)));
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::TimedOut)
    );

    let (state, firing) = begin(graph(3, vec!["timeout"], false)?)?;
    let (state, _) = admit(state, firing, 1)?;
    let (state, out) = finish_attempt(state, firing, 1, timeout_with_class(1, "timeout"));
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 10,
        }]
    );
    assert_eq!(state.result(NodeId::new(0)), None);
    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 1 }, Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2
        }]
    );
    let (state, _) = admit(state, firing, 2)?;
    let (state, out) = finish_attempt(state, firing, 2, timeout_with_class(2, "timeout"));
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 2,
            delay_ms: 20,
        }]
    );
    assert_eq!(state.result(NodeId::new(0)), None);
    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 2 }, Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 3
        }]
    );
    let (state, _) = admit(state, firing, 3)?;
    let (state, out) = finish_attempt(state, firing, 3, timeout_with_class(3, "timeout"));
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Retry { .. }))
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, attempt: 3, .. } if *id == firing)));
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::TimedOut)
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 3,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));
    assert!(out.records.iter().any(|record| matches!(record, Record::Host(Event::Routed { firing: id, attempt: 3, choices }) if *id == firing && choices.is_empty())));
    Ok(())
}
