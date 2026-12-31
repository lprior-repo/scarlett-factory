use scarlett_flow::{
    check,
    engine::{apply, start, Admission, Command, ErrorKind, Event, Out, Record, RunStatus},
    graph::{Graph, Node, NodeId},
    ids::{EdgeId, FiringId, ScopeId},
};
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    let mut node = Node::new("entry");
    node.config = Rc::new(json!({"value": "${{ params.value }}"}));
    graph.nodes = vec![node];
    graph.entries = vec![NodeId::new(0)];
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn started(context: serde_json::Value) -> Event {
    Event::Started {
        context: Rc::new(context),
        entry: None,
        execution: 4,
        max_executions: 8,
    }
}

#[test]
fn admission_before_start_is_recorded_and_rejected_without_starting_run() -> Result<(), String> {
    let state = start(checked_graph()?);
    let event = Event::Admitted {
        firing: None,
        attempt: 0,
        decision: Admission::Admit,
    };
    let expected_event = Event::Admitted {
        firing: None,
        attempt: 0,
        decision: Admission::Admit,
    };
    let (state, out) = apply(state, event, Out::default());

    assert_eq!(
        out.records,
        vec![
            Record::Host(expected_event),
            Record::Error(ErrorKind::UnknownDecision)
        ]
    );
    assert_eq!(out.commands, Vec::new());
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(!state.finished());
    assert_eq!(state.errors(), &[ErrorKind::UnknownDecision]);
    Ok(())
}

#[test]
fn error_end_terminates_turn_with_error_outcome_and_no_further_steps() -> Result<(), String> {
    let state = start(checked_graph()?);
    let (state, out) = apply(
        state,
        started(json!({"params": {"value": "input"}})),
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Failure,
                json!("failed"),
            ),
        },
        out,
    );

    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        out,
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(state.finished());
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));
    assert!(!out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { .. })));
    Ok(())
}

#[test]
fn duplicate_started_keeps_original_admission_context_and_terminal_error() -> Result<(), String> {
    let state = start(checked_graph()?);
    let original = started(json!({"params": {"value": "original"}}));
    let duplicate = started(json!({"params": {"value": "duplicate"}}));
    let expected_duplicate = started(json!({"params": {"value": "duplicate"}}));
    let (state, out) = apply(state, original, Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );

    let (state, out) = apply(state, duplicate, out);
    assert_eq!(
        out.records,
        vec![
            Record::Host(expected_duplicate),
            Record::Error(ErrorKind::InvalidEvent)
        ]
    );
    assert_eq!(out.commands, Vec::new());
    assert_eq!(state.errors(), &[ErrorKind::InvalidEvent]);

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1
        }]
    );

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Acquire(ScopeId::new(0)),
            Command::Start {
                firing: FiringId::new(1),
                node: NodeId::new(0),
                attempt: 1,
                generation: 0,
                scope: ScopeId::new(0),
                inputs: vec![scarlett_flow::engine::Token {
                    edge: EdgeId::new(u32::MAX),
                    from: FiringId::new(0),
                    generation: 0,
                    payload: Rc::new(serde_json::Value::Null),
                }],
                config: Rc::new(json!({"value": "original"})),
            },
        ]
    );

    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!("done"),
            ),
        },
        out,
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve {
            firing,
            groups,
            ..
        } if *firing == FiringId::new(1) && groups.is_empty()
    )));
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        out,
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(state.errors(), &[ErrorKind::InvalidEvent]);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));
    Ok(())
}
