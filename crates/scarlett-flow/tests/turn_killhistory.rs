use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn apply_event(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

fn graph() -> Result<scarlett_flow::CheckedGraph, String> {
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("work")],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(0)),
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn admitted() -> Result<(State, FiringId), String> {
    let (state, _) = apply_event(
        start(graph()?),
        Event::Started {
            context: Rc::new(json!({"case":"kill-history"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    if out.commands
        != [Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1,
        }]
    {
        return Err("entry admission was not requested".to_owned());
    }
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1)),
    ) {
        return Err("entry work did not start".to_owned());
    }
    Ok((state, FiringId::new(1)))
}

#[test]
fn kill_before_step_started_keeps_scope_until_late_finish() -> Result<(), String> {
    let (state, firing) = admitted()?;
    let (state, killed) = apply_event(state, Event::Kill(Target::Root));
    assert_eq!(
        killed.commands,
        vec![Command::Control {
            firing,
            control: Control::Kill,
        }]
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());
    assert_eq!(state.held().collect::<Vec<_>>(), vec![ScopeId::new(0)]);

    let (state, started) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    assert!(started.commands.is_empty());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());

    let outcome = Outcome::new(Status::Success, json!({"late":true}));
    let (state, finished) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
    );
    assert_eq!(
        state.result(NodeId::new(0)),
        Some(&NodeResult {
            status: Status::Success,
            output: Rc::new(json!({"late":true})),
            generation: 0,
            attempts: 1,
        })
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    let scope = ScopeId::new(0);
    assert_eq!(
        finished
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Release(released) if *released == scope))
            .count(),
        1
    );
    assert_eq!(
        finished
            .commands
            .iter()
            .filter(|command| matches!(
                command,
                Command::Finish {
                    status: RunStatus::Cancelled,
                    ..
                }
            ))
            .count(),
        1
    );
    assert!(
        finished
            .commands
            .iter()
            .all(|command| { !matches!(command, Command::Start { .. } | Command::Resolve { .. }) })
    );
    Ok(())
}

#[test]
fn started_worker_kill_records_late_success_without_routing() -> Result<(), String> {
    let (state, firing) = admitted()?;
    let (state, started) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    assert!(started.commands.is_empty());
    let (state, killed) = apply_event(state, Event::Kill(Target::Root));
    assert_eq!(
        killed.commands,
        vec![Command::Control {
            firing,
            control: Control::Kill,
        }]
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());

    let outcome = Outcome::new(Status::Success, json!({"worker":7}));
    let (state, finished) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
    );
    assert_eq!(
        state.result(NodeId::new(0)),
        Some(&NodeResult {
            status: Status::Success,
            output: Rc::new(json!({"worker":7})),
            generation: 0,
            attempts: 1,
        })
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    let scope = ScopeId::new(0);
    assert_eq!(
        finished
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Release(released) if *released == scope))
            .count(),
        1
    );
    assert_eq!(
        finished
            .commands
            .iter()
            .filter(|command| matches!(
                command,
                Command::Finish {
                    status: RunStatus::Cancelled,
                    ..
                }
            ))
            .count(),
        1
    );
    assert!(
        finished
            .commands
            .iter()
            .all(|command| { !matches!(command, Command::Start { .. } | Command::Resolve { .. }) })
    );
    Ok(())
}

#[test]
fn root_cancel_changes_live_status_before_worker_finishes() -> Result<(), String> {
    let (state, firing) = admitted()?;
    let (state, started) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    assert!(started.commands.is_empty());
    let (state, cancelled) = apply_event(state, Event::Cancel(Target::Root));
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());
    assert_eq!(
        cancelled.commands,
        vec![Command::Control {
            firing,
            control: Control::Cancel,
        }]
    );
    Ok(())
}

#[test]
fn killed_attempt_cannot_be_resurrected_by_readmission() -> Result<(), String> {
    let (state, firing) = admitted()?;
    let (state, killed) = apply_event(state, Event::Kill(Target::Root));
    assert_eq!(
        killed.commands,
        vec![Command::Control {
            firing,
            control: Control::Kill,
        }]
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());

    let (state, readmitted) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(
        readmitted
            .commands
            .iter()
            .all(|command| !matches!(command, Command::Start { .. }))
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());

    let (state, restarted) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    assert!(restarted.commands.is_empty());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());

    let outcome = Outcome::new(Status::Success, json!({"late": true}));
    let (state, finished) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
    );
    assert_eq!(
        state.result(NodeId::new(0)),
        Some(&NodeResult {
            status: Status::Success,
            output: Rc::new(json!({"late": true})),
            generation: 0,
            attempts: 1,
        })
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert!(
        finished
            .commands
            .iter()
            .all(|command| { !matches!(command, Command::Start { .. } | Command::Resolve { .. }) })
    );
    Ok(())
}
