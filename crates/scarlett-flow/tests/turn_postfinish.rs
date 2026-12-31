use scarlett_flow::{
    check,
    engine::{Admission, ErrorKind, Event, Out, Record, RunStatus, Status, apply, start},
    graph::{Edge, Graph, Node, NodeId},
    ids::{EdgeId, FiringId, ScopeId},
};
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("only")];
    graph.nodes[0].scope = ScopeId::new(0);
    graph.edges = Vec::<Edge>::new();
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn finished() -> Result<(scarlett_flow::engine::State, Out), String> {
    let mut state = start(checked_graph()?);
    let mut out = Out::default();

    (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request": "post-finish"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    (state, out) = apply(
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
            scarlett_flow::engine::Command::Acquire(ScopeId::new(0)),
            scarlett_flow::engine::Command::Start {
                firing: FiringId::new(1),
                node: NodeId::new(0),
                attempt: 1,
                generation: 0,
                scope: ScopeId::new(0),
                inputs: vec![scarlett_flow::engine::Token {
                    edge: EdgeId::new(u32::MAX),
                    from: FiringId::new(0),
                    generation: 0,
                    payload: Rc::new(json!(null)),
                }],
                config: Rc::new(json!({})),
            },
        ]
    );
    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(Status::Success, json!({"answer": 7})),
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        out,
    );
    Ok((state, out))
}

#[test]
fn progress_after_finish_is_an_error_without_effects() -> Result<(), String> {
    let (state, out) = finished()?;
    assert_eq!(state.status(), RunStatus::Success);
    let (state, out) = apply(
        state,
        Event::Progress {
            firing: FiringId::new(1),
            attempt: 1,
            value: json!({"late": true}),
        },
        out,
    );

    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(state.errors(), &[ErrorKind::AfterFinish]);
    assert_eq!(out.commands, Vec::new());
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Progress {
                firing: FiringId::new(1),
                attempt: 1,
                value: json!({"late": true}),
            }),
            Record::Error(ErrorKind::AfterFinish),
        ]
    );
    Ok(())
}

#[test]
fn duplicate_finish_after_finish_is_an_error_without_second_finish() -> Result<(), String> {
    let (state, out) = finished()?;
    let late = || Event::Finished {
        firing: FiringId::new(1),
        attempt: 1,
        outcome: scarlett_flow::engine::Outcome::new(Status::Success, json!({"answer": 99})),
    };
    let (state, out) = apply(state, late(), out);

    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| &*result.output),
        Some(&json!({"answer": 7}))
    );
    assert!(state.kv().is_empty());
    assert_eq!(state.errors(), &[ErrorKind::AfterFinish]);
    assert_eq!(out.commands, Vec::new());
    assert_eq!(
        out.records,
        vec![Record::Host(late()), Record::Error(ErrorKind::AfterFinish),]
    );
    Ok(())
}
#[test]
fn admission_after_finish_leaves_settled_state_unchanged() -> Result<(), String> {
    let (state, out) = finished()?;
    assert_eq!(state.status(), RunStatus::Success);
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );

    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| &*result.output),
        Some(&json!({"answer": 7}))
    );
    assert!(state.kv().is_empty());
    assert_eq!(state.errors(), &[ErrorKind::AfterFinish]);
    assert_eq!(out.commands, Vec::new());
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Admitted {
                firing: Some(FiringId::new(1)),
                attempt: 1,
                decision: Admission::Admit,
            }),
            Record::Error(ErrorKind::AfterFinish),
        ]
    );
    Ok(())
}
