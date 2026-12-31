use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn running_tree() -> Result<(State, Out), String> {
    let mut graph = Graph::default();
    graph.scopes.push(Scope {
        name: "child".to_owned(),
        parent: Some(ScopeId::new(0)),
    });
    let mut root = Node::new("root");
    root.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes.push(root);
    let mut child = Node::new("child");
    child.scope = ScopeId::new(1);
    graph.nodes.push(child);
    graph.nodes.push(Node::new("parent"));
    graph
        .edges
        .push(Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)));
    graph
        .edges
        .push(Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)));
    graph.entries.push(NodeId::new(0));
    graph.finish = Some(NodeId::new(2));
    let checked = match check(graph) {
        Ok(checked) => checked,
        Err(issues) => return Err(format!("scope tree graph rejected: {issues:?}")),
    };
    let mut state = start(checked);
    let mut out = Out::default();
    (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request": "scope-tree"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        out,
    );
    if out.commands
        != vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    {
        return Err("start admission missing".to_owned());
    }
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
    if !matches!(out.commands.as_slice(), [Command::Acquire(scope), Command::Start { firing, node, .. }] if *scope == ScopeId::new(0) && *firing == FiringId::new(1) && *node == NodeId::new(0))
    {
        return Err("root did not acquire".to_owned());
    }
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
            outcome: Outcome::new(Status::Success, json!("root")),
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![
                Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                Choice {
                    group: 1,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    if !matches!(out.commands.as_slice(), [Command::Acquire(scope), Command::Start { firing, node, .. }] if *scope == ScopeId::new(1) && *firing == FiringId::new(2) && *node == NodeId::new(1))
    {
        return Err("child did not acquire".to_owned());
    }
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(3)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    if !matches!(out.commands.as_slice(), [Command::Start { firing, node, .. }] if *firing == FiringId::new(3) && *node == NodeId::new(2))
    {
        return Err("parent did not reuse ancestor".to_owned());
    }
    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
        out,
    );
    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(3),
            attempt: 1,
        },
        out,
    );
    Ok((state, out))
}

fn finish_node(state: State, out: Out, firing: FiringId, payload: &str) -> (State, Out) {
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(payload)),
        },
        out,
    );
    apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
        out,
    )
}

fn releases(commands: &[Command], scope: ScopeId) -> usize {
    commands
        .iter()
        .filter(|command| **command == Command::Release(scope))
        .count()
}

#[test]
fn sibling_scope_release_retains_pending_sibling_then_releases_ancestor() -> Result<(), String> {
    let (state, out) = running_tree()?;
    let (state, out) = finish_node(state, out, FiringId::new(2), "child");
    assert_eq!(releases(&out.commands, ScopeId::new(1)), 1);
    assert_eq!(releases(&out.commands, ScopeId::new(0)), 0);
    assert!(!state.finished());
    let (state, out) = finish_node(state, out, FiringId::new(3), "parent");
    assert_eq!(releases(&out.commands, ScopeId::new(1)), 0);
    assert_eq!(releases(&out.commands, ScopeId::new(0)), 1);
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(command, Command::Release(_)))
            .count(),
        1
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    Ok(())
}

#[test]
fn child_release_keeps_running_parent_scope() -> Result<(), String> {
    let (state, out) = running_tree()?;
    let (state, out) = finish_node(state, out, FiringId::new(2), "child");
    assert_eq!(releases(&out.commands, ScopeId::new(1)), 1);
    assert_eq!(releases(&out.commands, ScopeId::new(0)), 0);
    assert!(!state.finished());
    let (state, out) = finish_node(state, out, FiringId::new(3), "parent");
    assert_eq!(releases(&out.commands, ScopeId::new(1)), 0);
    assert_eq!(releases(&out.commands, ScopeId::new(0)), 1);
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(command, Command::Finish { .. }))
            .count(),
        1
    );
    assert_eq!(state.status(), RunStatus::Success);
    Ok(())
}

#[test]
fn parent_first_release_waits_for_child_and_releases_both_once() -> Result<(), String> {
    let (state, out) = running_tree()?;
    let (state, out) = finish_node(state, out, FiringId::new(3), "parent");
    assert_eq!(releases(&out.commands, ScopeId::new(1)), 0);
    assert_eq!(releases(&out.commands, ScopeId::new(0)), 0);
    assert!(!state.finished());
    let (state, out) = finish_node(state, out, FiringId::new(2), "child");
    assert_eq!(releases(&out.commands, ScopeId::new(1)), 1);
    assert_eq!(releases(&out.commands, ScopeId::new(0)), 1);
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| matches!(command, Command::Finish { .. }))
            .count(),
        1
    );
    assert_eq!(state.status(), RunStatus::Success);
    Ok(())
}
