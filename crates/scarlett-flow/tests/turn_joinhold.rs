use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Graph, Group, Join, Node, Scope};
use scarlett_flow::ids::{EdgeId, FiringId, NodeId, ScopeId};
use serde_json::json;
use std::rc::Rc;

fn graph() -> Graph {
    let mut a = Node::new("a");
    a.scope = ScopeId::new(1);
    a.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut b = Node::new("b");
    b.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut join = Node::new("join");
    join.scope = ScopeId::new(1);
    join.join = Join::All;
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![a, b, join],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
        ],
        scopes: vec![
            Scope::default(),
            Scope {
                name: "child".to_owned(),
                parent: Some(ScopeId::new(0)),
            },
        ],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: Some(NodeId::new(2)),
    }
}

fn finish(state: State, firing: FiringId, payload: serde_json::Value) -> (State, Out) {
    let state = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    )
    .0;
    let state = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, payload),
        },
        Out::default(),
    )
    .0;
    apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: if firing == FiringId::new(1) {
                vec![Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false,
                }]
            } else if firing == FiringId::new(2) {
                vec![Choice {
                    group: 0,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                }]
            } else {
                Vec::new()
            },
        },
        Out::default(),
    )
}

#[test]
fn all_join_holds_child_scope_until_both_entries_arrive() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let mut state = scarlett_flow::engine::start(checked);
    state = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"run": "join-hold"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    )
    .0;
    state = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0;

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Acquire(scope), Command::Start { firing, node, .. }]
            if *scope == ScopeId::new(1)
                && *firing == FiringId::new(1)
                && *node == NodeId::new(0)
    ));

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Acquire(scope), Command::Start { firing, node, .. }]
            if *scope == ScopeId::new(0)
                && *firing == FiringId::new(2)
                && *node == NodeId::new(1)
    ));

    let (state, out) = finish(state, FiringId::new(1), json!("a"));
    assert!(
        !out.commands
            .iter()
            .any(|command| *command == Command::Release(ScopeId::new(1)))
    );
    assert!(!out.commands.iter().any(|command| {
        matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(3))
    }));

    let (state, out) = finish(state, FiringId::new(2), json!("b"));
    assert!(out.commands.iter().any(|command| {
        matches!(command, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(3))
    }));

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(3)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Start { firing, node, .. }]
            if *firing == FiringId::new(3) && *node == NodeId::new(2)
    ));

    let (_, out) = finish(state, FiringId::new(3), json!("joined"));
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| **command == Command::Release(ScopeId::new(1)))
            .count(),
        1
    );
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Success,
                ..
            }
        )
    }));
    Ok(())
}

#[test]
fn all_join_gate_waits_for_every_branch() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let mut state = scarlett_flow::engine::start(checked);
    state = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"run": "join-gate"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    )
    .0;
    state = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0;
    state = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0;
    state = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0;

    let (state, out) = finish(state, FiringId::new(1), json!("a"));
    assert!(!out.commands.iter().any(|command| {
        matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(3))
    }));

    let (_, out) = finish(state, FiringId::new(2), json!("b"));
    assert!(out.commands.iter().any(|command| {
        matches!(command, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(3))
    }));
    Ok(())
}
