use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Graph, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn checked() -> Result<scarlett_flow::CheckedGraph, String> {
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("work")],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(0)),
    };
    check(graph).map_err(|issues| format!("graph check failed:: {} issue(s)", issues.len()))
}

fn admitted() -> Result<(State, Out), String> {
    let (state, _) = apply(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"request":"stop"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    Ok(apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    ))
}

#[test]
fn repeated_cancel_before_step_started_is_idempotent() -> Result<(), String> {
    let (state, _) = admitted()?;
    let (state, first) = apply(state, Event::Cancel(Target::Root), Out::default());
    assert!(first.records.first() == Some(&Record::Host(Event::Cancel(Target::Root))));
    assert!(!first.records.iter().any(|record| {
        matches!(
            record,
            Record::Applied { .. } | Record::Emitted { .. } | Record::Host(Event::Routed { .. })
        )
    }));
    assert!(!first.commands.iter().any(|command| {
        matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1))
    }));

    let (state, second) = apply(state, Event::Cancel(Target::Root), Out::default());
    assert_eq!(
        second.records,
        vec![Record::Host(Event::Cancel(Target::Root))]
    );
    assert!(second.commands.is_empty());
    assert!(!state.finished());

    let (state, started) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    assert!(started.commands.is_empty());
    let (state, finished) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!(null)),
        },
        Out::default(),
    );
    assert!(finished.commands.iter().any(|command| matches!(command, Command::Resolve { firing, attempt: 1, .. } if *firing == FiringId::new(1))));
    assert!(!state.finished());
    let (state, routed) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(routed.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            ..
        }
    )));
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Cancelled);
    Ok(())
}

#[test]
fn kill_escalates_a_running_step_with_distinct_signals() -> Result<(), String> {
    let (state, _) = admitted()?;
    let (state, started) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    assert!(started.commands.is_empty());

    let (state, cancelled) = apply(state, Event::Cancel(Target::Root), Out::default());
    assert_eq!(
        cancelled.commands,
        vec![Command::Control {
            firing: FiringId::new(1),
            control: Control::Cancel,
        }]
    );

    let (_, killed) = apply(state, Event::Kill(Target::Root), Out::default());
    assert_eq!(
        killed.commands,
        vec![Command::Control {
            firing: FiringId::new(1),
            control: Control::Kill,
        }]
    );
    Ok(())
}

#[test]
fn killed_scope_never_routes_a_late_success() -> Result<(), String> {
    let (state, _) = admitted()?;
    let (state, started) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    assert!(started.commands.is_empty());
    let (state, killed) = apply(state, Event::Kill(Target::Root), Out::default());
    assert_eq!(
        killed.commands,
        vec![Command::Control {
            firing: FiringId::new(1),
            control: Control::Kill
        }]
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());

    let (state, finished) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"answer": 42})),
        },
        Out::default(),
    );
    assert_eq!(
        state.result(NodeId::new(0)),
        Some(&NodeResult {
            status: Status::Success,
            output: Rc::new(json!({"answer": 42})),
            generation: 0,
            attempts: 1,
        })
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert!(finished.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            ..
        }
    )));
    assert!(
        finished
            .commands
            .iter()
            .any(|command| matches!(command, Command::Release(_)))
    );
    assert!(
        !finished
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. } | Command::Resolve { .. }))
    );
    Ok(())
}
