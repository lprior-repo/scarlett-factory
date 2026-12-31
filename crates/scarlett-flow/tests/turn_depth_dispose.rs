use scarlett_flow::{
    CheckedGraph, check,
    engine::{Admission, Command, ErrorKind, Event, Out, Outcome, Record, Status, apply, start},
    graph::{Graph, Node, NodeId},
    ids::{FiringId, ScopeId},
};
use serde_json::{Map, Value};
use std::rc::Rc;

fn checked_graph() -> Result<CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("entry")];
    graph.nodes[0].scope = ScopeId::new(0);
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn deeply_nested_value(depth: usize) -> Value {
    let mut value = Value::Null;
    for _ in 0..depth {
        value = Value::Array(vec![value]);
    }
    value
}

fn active_firing() -> Result<scarlett_flow::State, String> {
    let (state, out) = apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(Value::Null),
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
        return Err("root admission was not issued".to_owned());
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
    if out.commands
        != [Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1,
        }]
    {
        return Err("firing admission was not issued".to_owned());
    }
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    if !out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1)),
    ) {
        return Err("firing start was not issued".to_owned());
    }
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    if !out.commands.is_empty() {
        return Err("step start emitted an unexpected command".to_owned());
    }
    Ok(state)
}

fn assert_rejected(out: &Out) {
    assert_eq!(
        out.records,
        [
            Record::Host(Event::RejectedPayload),
            Record::Error(ErrorKind::Limit),
        ]
    );
    assert!(out.commands.is_empty());
}

#[test]
fn overdeep_started_value_is_rejected_without_retaining_or_starting() -> Result<(), String> {
    let (state, out) = apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(deeply_nested_value(12_000)),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    assert_rejected(&out);
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    Ok(())
}

#[test]
fn deep_outcome_original_chain_and_metrics_are_rejected_without_panic() -> Result<(), String> {
    let mut metrics = Map::new();
    metrics.insert("deep".to_owned(), deeply_nested_value(12_000));

    let mut outcome = Outcome::new(Status::Success, Value::Null);
    outcome.metrics = metrics;
    for _ in 0..4_000 {
        let mut outer = Outcome::new(Status::Success, Value::Null);
        outer.original = Some(Box::new(outcome));
        outcome = outer;
    }

    let (state, out) = apply(
        active_firing()?,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome,
        },
        Out::default(),
    );
    assert_rejected(&out);
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    Ok(())
}
