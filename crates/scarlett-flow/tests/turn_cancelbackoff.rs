use std::rc::Rc;

use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;

fn retry_graph() -> Graph {
    let mut node = Node::new("work");
    node.retry = Retry {
        attempts: 2,
        initial_ms: 250,
        factor: 2,
        max_ms: 1000,
        classes: Vec::new(),
        accept_partial: false,
        ..Retry::default()
    };
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    }
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

fn admitted_running() -> Result<(State, FiringId), String> {
    let checked = check(retry_graph())
        .map_err(|issues| format!("retry graph rejected: {} issues", issues.len()))?;
    let (state, out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"request":"cancel-backoff"})),
            entry: Some(NodeId::new(0)),
            execution: 1,
            max_executions: 1,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let firing = FiringId::new(1);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 1
        }]
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(
        command, Command::Start { firing: id, attempt: 1, .. } if *id == firing
    )));
    let (state, out) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    assert!(out.commands.is_empty());
    Ok((state, firing))
}

#[test]
fn cancellation_mid_backoff_routes_cancelled_and_ignores_one_elapsed() -> Result<(), String> {
    let checked = check(retry_graph())
        .map_err(|issues| format!("retry graph rejected: {} issues", issues.len()))?;
    let (mut state, out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"request":"cancel-backoff"})),
            entry: Some(NodeId::new(0)),
            execution: 1,
            max_executions: 1,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );

    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    state = next;
    let firing = FiringId::new(1);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 1
        }]
    );
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    state = next;
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing: id, attempt: 1, .. } if *id == firing)
    ));

    let (next, out) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    state = next;
    assert!(out.commands.is_empty());

    let (next, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"code":"temporary"})),
        },
    );
    state = next;
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 250,
        }]
    );
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Host(Event::Finished { firing: id, attempt: 1, outcome })
            if *id == firing && *outcome.output == json!({"code":"temporary"})
    )));

    let (next, out) = apply_event(state, Event::Cancel(Target::Root));
    state = next;
    assert_eq!(out.records, vec![Record::Host(Event::Cancel(Target::Root))]);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve {
            firing: id,
            attempt: 1,
            groups,
            ..
        } if *id == firing && groups.is_empty()
    )));
    assert_eq!(state.status(), RunStatus::Cancelled);

    let (next, out) = apply_event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    state = next;
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Host(Event::Routed {
            firing: id,
            attempt: 1,
            choices,
        }) if *id == firing && choices.is_empty()
    )));
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            restart: None,
            ..
        }
    )));

    let (next, out) = apply_event(state, Event::Elapsed { firing, attempt: 1 });
    assert_eq!(next.status(), RunStatus::Cancelled);
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Elapsed { firing, attempt: 1 })]
    );
    assert!(out.commands.is_empty());
    Ok(())
}

#[test]
fn cancelled_routing_is_terminal_and_rejects_a_second_finish() -> Result<(), String> {
    let checked = check(retry_graph())
        .map_err(|issues| format!("retry graph rejected: {} issues", issues.len()))?;
    let (mut state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({})),
            entry: Some(NodeId::new(0)),
            execution: 1,
            max_executions: 1,
        },
    );
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    state = next;
    let firing = FiringId::new(1);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }]
    );
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    state = next;
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing: id, attempt: 1, .. } if *id == firing)
    ));
    let (next, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    state = next;

    let (next, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"ready":true})),
        },
    );
    state = next;
    assert!(
        out.commands
            .iter()
            .any(|command| matches!(command, Command::Resolve {
        firing: id,
        attempt: 1,
        groups,
        ..
    } if *id == firing && groups.is_empty()))
    );

    let (next, out) = apply_event(state, Event::Cancel(Target::Root));
    state = next;
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Host(Event::Cancel(Target::Root))))
    );

    let (next, out) = apply_event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    state = next;
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Host(Event::Routed {
        firing: id,
        attempt: 1,
        choices
    }) if *id == firing && choices.is_empty()))
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Start { .. }))
    );

    let (next, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"late":true})),
        },
    );
    assert_eq!(next.status(), RunStatus::Cancelled);
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Finished {
                firing,
                attempt: 1,
                outcome: Outcome::new(Status::Success, json!({"late":true})),
            }),
            Record::Error(ErrorKind::AfterFinish),
        ]
    );
    assert!(out.commands.is_empty());
    Ok(())
}

#[test]
fn cancelled_backoff_elapsed_is_consumed_before_route() -> Result<(), String> {
    let (state, firing) = admitted_running()?;
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"code":"temporary"})),
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 250
        }]
    );
    let (state, out) = apply_event(state, Event::Cancel(Target::Root));
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(out.commands.iter().any(|command| matches!(
        command, Command::Resolve { firing: id, attempt: 1, groups, .. }
            if *id == firing && groups.is_empty()
    )));
    let (state, out) = apply_event(state, Event::Elapsed { firing, attempt: 1 });
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Elapsed { firing, attempt: 1 })]
    );
    assert!(out.commands.is_empty());
    let (state, out) = apply_event(state, Event::Elapsed { firing, attempt: 1 });
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Elapsed { firing, attempt: 1 }),
            Record::Error(ErrorKind::AfterFinish),
        ]
    );
    assert!(out.commands.is_empty());
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(out.records.iter().any(|record| matches!(
        record, Record::Host(Event::Routed { firing: id, attempt: 1, choices })
            if *id == firing && choices.is_empty()
    )));
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            restart: None,
            ..
        }
    )));
    Ok(())
}

#[test]
fn retry_attempt_limit_does_not_schedule_a_third_attempt() -> Result<(), String> {
    let (state, firing) = admitted_running()?;
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"code":"temporary"})),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Retry {
            firing: id,
            attempt: 1,
            delay_ms: 250,
        } if *id == firing
    )));

    let (state, out) = apply_event(state, Event::Elapsed { firing, attempt: 1 });
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Admit {
            firing: Some(id),
            attempt: 2,
        } if *id == firing
    )));
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 2,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Start {
            firing: id,
            attempt: 2,
            ..
        } if *id == firing
    )));
    let (state, out) = apply_event(state, Event::StepStarted { firing, attempt: 2 });
    assert!(out.commands.is_empty());

    let (_, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 2,
            outcome: Outcome::new(Status::Failure, json!({"code":"permanent"})),
        },
    );
    assert!(out.commands.iter().all(|command| !matches!(command, Command::Retry { .. })));
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Host(Event::Finished { firing: id, attempt: 2, outcome })
            if *id == firing && *outcome.output == json!({"code":"permanent"})
    )));
    Ok(())
}
