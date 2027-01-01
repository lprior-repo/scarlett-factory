use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};
use serde_json::json;
use std::collections::BTreeMap;
use std::rc::Rc;

fn graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut entry = Node::new("entry");
    entry.join = Join::Any;
    entry.max_firings = 2;
    entry.groups = vec![Group::first(vec![EdgeId::new(0)])];

    let mut step = Node::new("step");
    step.join = Join::Any;
    step.max_firings = 2;
    step.groups = vec![Group::first(vec![EdgeId::new(1)])];

    let mut finish = Node::new("finish");
    finish.join = Join::Any;
    finish.max_firings = 2;

    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![entry, step, finish],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
        ],
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    })
    .map_err(|issues| format!("invalid test graph: {issues:?}"))
}

fn carry_start(prior: BTreeMap<NodeId, u32>) -> Event {
    Event::StartedWithCounts {
        context: Rc::new(json!({"request": "carry-budget"})),
        entry: Some(NodeId::new(0)),
        execution: 1,
        max_executions: 1,
        prior_firings: prior,
    }
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn start_root(state: State) -> (State, Out) {
    apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    )
}

#[test]
fn carried_count_one_allows_forced_entry_attempt() -> Result<(), String> {
    let mut prior = BTreeMap::new();
    prior.insert(NodeId::new(0), 1);
    let (state, out) = apply_event(start(graph()?), carry_start(prior));
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );

    let (state, out) = start_root(state);
    let (firing, attempt) = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt,
            } => Some((*firing, *attempt)),
            _ => None,
        })
        .ok_or_else(|| format!("missing entry attempt: {:?}", out.commands))?;
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt,
            decision: Admission::Admit,
        },
    );
    assert!(out
        .commands
        .iter()
        .any(|command| { matches!(command, Command::Acquire(_)) }));
    assert!(out.commands.iter().any(|command| {
        matches!(command, Command::Start { firing: actual, node, .. } if *actual == firing && *node == NodeId::new(0))
    }), "forced entry was not launched: {:?}", out.commands);
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(ErrorKind::Budget))));
    assert!(!state.finished());
    Ok(())
}

#[test]
fn carried_count_two_fails_budget_without_launch_or_history() -> Result<(), String> {
    let mut prior = BTreeMap::new();
    prior.insert(NodeId::new(0), 2);
    let (state, out) = apply_event(start(graph()?), carry_start(prior));
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );

    let (state, out) = start_root(state);
    assert!(out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(ErrorKind::Budget))));
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Failed,
                ..
            }
        )
    }));
    assert!(!out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { .. })));
    assert!(state.completions().next().is_none());
    assert!(state.finished());
    Ok(())
}

#[test]
fn unknown_prior_id_does_not_block_admission() -> Result<(), String> {
    let prior = BTreeMap::from([(NodeId::new(99), 1)]);
    let (state, out) = apply_event(start(graph()?), carry_start(prior));
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(_))));

    let (state, out) = start_root(state);
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(_))));
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Admit {
                firing: Some(_),
                attempt: 1
            }
        )
    }));
    assert!(!state.finished());
    Ok(())
}

#[test]
fn unknown_prior_id_does_not_bypass_valid_budget_fence() -> Result<(), String> {
    let prior = BTreeMap::from([(NodeId::new(0), 2), (NodeId::new(99), 1)]);
    let (state, out) = apply_event(start(graph()?), carry_start(prior));
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(_))));

    let (state, out) = start_root(state);
    assert!(out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(ErrorKind::Budget))));
    assert!(!out
        .commands
        .iter()
        .any(|command| { matches!(command, Command::Start { .. }) }));
    assert!(state.finished());
    Ok(())
}

#[test]
fn ordinary_and_duplicate_start_do_not_reset_carried_counters() -> Result<(), String> {
    let mut prior = BTreeMap::new();
    prior.insert(NodeId::new(0), 2);
    let (state, _) = apply_event(start(graph()?), carry_start(prior));
    let (state, ordinary) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({"request": "ordinary"})),
            entry: Some(NodeId::new(0)),
            execution: 2,
            max_executions: 1,
        },
    );
    assert!(ordinary
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(ErrorKind::InvalidEvent))));
    assert!(ordinary.commands.is_empty());

    let (state, duplicate) = apply_event(
        state,
        Event::StartedWithCounts {
            context: Rc::new(json!({"request": "duplicate"})),
            entry: Some(NodeId::new(0)),
            execution: 3,
            max_executions: 1,
            prior_firings: BTreeMap::from([(NodeId::new(0), 0)]),
        },
    );
    assert!(duplicate
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(ErrorKind::InvalidEvent))));
    assert!(duplicate.commands.is_empty());

    let (state, out) = start_root(state);
    assert!(out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(ErrorKind::Budget))));
    assert!(!out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { .. })));
    assert!(state.finished());
    Ok(())
}
