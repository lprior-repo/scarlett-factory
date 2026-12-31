use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Command, Event, Out, Record, RunStatus, Status, apply, start,
};
use scarlett_flow::graph::{Graph, Node, NodeId};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("gate")];
    graph.entries = vec![NodeId::new(0)];
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn begin() -> Result<(scarlett_flow::engine::State, Out), String> {
    let state = start(checked_graph()?);
    Ok(apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request":"x"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    ))
}

#[test]
fn skipped_attempt_routes_without_starting_a_worker() -> Result<(), String> {
    let (state, out) = begin()?;
    assert_eq!(
        out.records.first(),
        Some(&Record::Host(Event::Started {
            context: Rc::new(json!({"request":"x"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        }))
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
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
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Start { .. }))
    );
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Skip(scarlett_flow::engine::Outcome::new(
                Status::Skipped,
                json!({"why":"policy"}),
            )),
        },
        out,
    );
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::Skipped)
    );
    assert_eq!(
        state
            .result(NodeId::new(0))
            .map(|result| &*result.output),
        Some(&json!({"why":"policy"}))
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
    assert!(out.records.iter().any(|record| matches!(record, Record::Host(Event::Routed { firing, attempt: 1, choices }) if *firing == FiringId::new(1) && choices.is_empty())));
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Host(Event::StepStarted { .. })))
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Start { .. }))
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.errors().is_empty());
    Ok(())
}

#[test]
fn blocked_attempt_routes_and_finishes_with_admission_error_without_starting_worker()
-> Result<(), String> {
    let (state, out) = begin()?;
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
            decision: Admission::Block("capacity".to_owned()),
        },
        out,
    );
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::Failure)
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
    assert!(out.records.iter().any(|record| matches!(record, Record::Host(Event::Routed { firing, attempt: 1, choices }) if *firing == FiringId::new(1) && choices.is_empty())));
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Host(Event::StepStarted { .. })))
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Start { .. }))
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(
        state
            .errors()
            .iter()
            .any(|error| *error == scarlett_flow::engine::ErrorKind::AdmissionBlocked)
    );
    Ok(())
}
