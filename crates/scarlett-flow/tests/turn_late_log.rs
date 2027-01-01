use std::rc::Rc;

use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;

fn retry_graph() -> Graph {
    let mut node = Node::new("retry");
    node.retry = Retry {
        attempts: 2,
        initial_ms: 10,
        factor: 2,
        max_ms: 20,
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
    apply(state, event, Out::default())
}

fn waiting_retry() -> Result<(State, FiringId), String> {
    let checked = check(retry_graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"request": "late-log"})),
            entry: Some(NodeId::new(0)),
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let firing = FiringId::new(1);
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"retry": true})),
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 10,
        }]
    );
    Ok((state, firing))
}

#[test]
fn cancelled_retry_late_timer_is_consumed_once_after_empty_route() -> Result<(), String> {
    let (state, firing) = waiting_retry()?;
    let (state, cancelled) = apply_event(state, Event::Cancel(Target::Root));
    assert_eq!(
        cancelled.records,
        vec![Record::Host(Event::Cancel(Target::Root))]
    );
    assert!(cancelled.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing: id, attempt: 1, groups, .. }
            if *id == firing && groups.is_empty()
    )));
    assert_eq!(state.status(), RunStatus::Cancelled);

    let (state, routed) = apply_event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(routed.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            ..
        }
    )));

    let timer = Event::Elapsed { firing, attempt: 1 };
    let (state, late) = apply_event(state, timer);
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert_eq!(late.commands, Vec::new());
    assert_eq!(
        late.records,
        vec![Record::Host(Event::Elapsed { firing, attempt: 1 })]
    );

    let (state, duplicate) = apply_event(state, Event::Elapsed { firing, attempt: 1 });
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert_eq!(duplicate.commands, Vec::new());
    assert_eq!(
        duplicate.records,
        vec![
            Record::Host(Event::Elapsed { firing, attempt: 1 }),
            Record::Error(ErrorKind::AfterFinish)
        ]
    );
    Ok(())
}

fn normal_finished() -> Result<(State, FiringId, Out), String> {
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("done")],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(0)),
    };
    let checked = check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let firing = FiringId::new(1);
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"done": true})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    Ok((state, firing, out))
}

#[test]
fn late_started_after_normal_finish_is_logged_and_rejected() -> Result<(), String> {
    let (state, firing, finished) = normal_finished()?;
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    assert_eq!(
        finished
            .commands
            .iter()
            .filter(|command| matches!(
                command,
                Command::Finish {
                    status: RunStatus::Success,
                    ..
                }
            ))
            .count(),
        1
    );
    assert_eq!(
        finished
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Finish { .. }))
            .count(),
        1
    );
    let late = Event::StepStarted { firing, attempt: 1 };
    let (state, out) = apply_event(state, late);
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(out.commands.is_empty());
    assert_eq!(
        finished
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Finish { .. }))
            .count(),
        1
    );
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::StepStarted { firing, attempt: 1 }),
            Record::Error(ErrorKind::AfterFinish)
        ]
    );
    Ok(())
}
