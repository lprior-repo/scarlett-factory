use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![
            Node {
                budget_explicit: false,
                groups: vec![Group::first(vec![EdgeId::new(0)])],
                ..Node::new("parent")
            },
            Node::new("child"),
        ],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

#[test]
fn stale_block_attempt_is_rejected_before_valid_block_reply() -> Result<(), String> {
    let (state, out) = apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"request":"stale-block"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    let (state, _out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    let firing = FiringId::new(1);
    let (state, stale) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 0,
            decision: Admission::Block("stale reason".to_owned()),
        },
        Out::default(),
    );
    assert!(stale.commands.is_empty());
    assert!(
        stale
            .records
            .iter()
            .any(|r| matches!(r, Record::Error(ErrorKind::UnknownDecision)))
    );
    assert!(state.result_outcome(NodeId::new(0)).is_none());
    assert!(state.completions().next().is_none());
    let (state, valid) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Block("valid reason".to_owned()),
        },
        Out::default(),
    );
    assert!(
        valid
            .commands
            .iter()
            .any(|c| matches!(c, Command::Resolve { firing: id, .. } if *id == firing))
    );
    let outcome = state
        .result_outcome(NodeId::new(0))
        .ok_or_else(|| "missing outcome".to_owned())?;
    assert_eq!(outcome.class.as_deref(), Some("admission_blocked"));
    assert_eq!(outcome.message.as_deref(), Some("valid reason"));
    assert_eq!(&*outcome.output, &json!(null));
    assert_eq!(state.errors(), &[ErrorKind::UnknownDecision, ErrorKind::AdmissionBlocked]);
    Ok(())
}

#[test]
fn empty_block_reason_is_preserved_in_valid_block_reply() -> Result<(), String> {
    let (state, out) = apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"request":"empty-block"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    let (state, _out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    let firing = FiringId::new(1);
    let (state, reply) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Block(String::new()),
        },
        Out::default(),
    );
    assert!(
        reply
            .commands
            .iter()
            .any(|c| matches!(c, Command::Resolve { firing: id, .. } if *id == firing))
    );
    let outcome = state
        .result_outcome(NodeId::new(0))
        .ok_or_else(|| "missing outcome".to_owned())?;
    assert_eq!(outcome.class.as_deref(), Some("admission_blocked"));
    assert_eq!(outcome.message.as_deref(), Some(""));
    assert_eq!(&*outcome.output, &json!(null));
    Ok(())
}
