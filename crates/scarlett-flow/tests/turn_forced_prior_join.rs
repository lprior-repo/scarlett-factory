use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Graph, Join, Node};
use scarlett_flow::ids::{EdgeId, FiringId, NodeId};
use serde_json::json;
use std::collections::BTreeMap;
use std::rc::Rc;

fn graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut left = Node::new("left");
    left.groups = vec![scarlett_flow::graph::Group::first(vec![EdgeId::new(0)])];
    let mut right = Node::new("right");
    right.groups = vec![scarlett_flow::graph::Group::first(vec![EdgeId::new(1)])];
    let mut joined = Node::new("joined");
    joined.join = Join::All;
    joined.max_firings = 2;
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![left, right, joined],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
        ],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: Some(NodeId::new(2)),
        ..Graph::default()
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn start(prior: u32) -> Result<(State, Out), String> {
    let state = scarlett_flow::engine::start(graph()?);
    let (state, out) = apply(
        state,
        Event::StartedWithCounts {
            context: Rc::new(json!({"run": "forced-join"})),
            entry: Some(NodeId::new(2)),
            execution: 1,
            max_executions: 1,
            prior_firings: BTreeMap::from([(NodeId::new(2), prior)]),
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    Ok(apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    ))
}

#[test]
fn forced_join_prior_one_starts_only_joined_node() -> Result<(), String> {
    let (state, out) = start(1)?;
    let firing = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| format!("missing forced admission: {:?}", out.commands))?;
    assert_eq!(firing, FiringId::new(1));
    assert!(out.records.iter().any(|record| {
        matches!(record, Record::Emitted { to, token } if *to == NodeId::new(2)
            && token.from == FiringId::new(0)
            && token.generation == 0)
    }));

    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| {
        matches!(command, Command::Start { firing: actual, node, generation, .. }
            if *actual == firing && *node == NodeId::new(2) && *generation == 0)
    }));
    assert!(!out.commands.iter().any(|command| {
        matches!(command, Command::Start { node, .. } if *node != NodeId::new(2))
    }));
    assert!(
        !out.records
            .iter()
            .any(|record| { matches!(record, Record::Error(ErrorKind::Budget)) })
    );
    Ok(())
}

#[test]
fn forced_join_prior_two_hits_budget_without_starting_any_node() -> Result<(), String> {
    let (state, out) = start(2)?;
    assert!(
        out.records
            .iter()
            .any(|record| { matches!(record, Record::Error(ErrorKind::Budget)) })
    );
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Failed,
                ..
            }
        )
    }));
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    assert!(state.finished());
    Ok(())
}

#[test]
fn forced_join_prior_zero_starts_only_joined_node() -> Result<(), String> {
    let (state, out) = start(0)?;
    let firing = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| format!("missing forced admission: {:?}", out.commands))?;
    assert_eq!(firing, FiringId::new(1));
    assert!(!out.records.iter().any(|record| {
        matches!(record, Record::Error(ErrorKind::Budget))
    }));

    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| {
        matches!(command, Command::Start { firing: actual, node, generation, .. }
            if *actual == firing && *node == NodeId::new(2) && *generation == 0)
    }));
    assert!(!out.commands.iter().any(|command| {
        matches!(command, Command::Start { node, .. } if *node != NodeId::new(2))
    }));
    Ok(())
}
#[test]
fn forced_join_max_count_hits_budget_without_starting_any_node() -> Result<(), String> {
    let (state, out) = start(u32::MAX)?;
    assert!(
        out.records
            .iter()
            .any(|record| { matches!(record, Record::Error(ErrorKind::Budget)) })
    );
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Failed,
                ..
            }
        )
    }));
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    assert!(state.finished());
    Ok(())
}
