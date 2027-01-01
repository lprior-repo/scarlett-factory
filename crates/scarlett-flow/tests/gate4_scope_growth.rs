use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, Graph, Group, Growth, LiveGraph, Node, Scope};
use scarlett_flow::ids::{EdgeId, NodeId, ScopeId};

fn admitted_graph() -> Graph {
    let mut start = Node::new("start");
    start.groups = vec![Group::first(vec![EdgeId::new(0)])];
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![start, Node::new("finish")],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Scope {
            name: "root".into(),
            parent: None,
        }],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

fn checked_live_graph() -> Result<LiveGraph, String> {
    let checked = check(admitted_graph()).map_err(|error| format!("{error:?}"))?;
    Ok(LiveGraph::new(checked))
}

#[test]
fn growth_assigns_child_scope_and_preserves_withdrawn_work() -> Result<(), String> {
    let mut live = checked_live_graph()?;
    let first = Growth {
        scopes: vec![Scope {
            name: "child".into(),
            parent: Some(ScopeId::new(0)),
        }],
        nodes: vec![Node {
            budget_explicit: false,
            scope: ScopeId::new(1),
            ..Node::new("added")
        }],
        edges: Vec::new(),
        withdraw_nodes: vec![NodeId::new(1)],
        withdraw_edges: vec![EdgeId::new(0)],
    };

    live.grow(first).map_err(|error| format!("{error:?}"))?;

    assert_eq!(live.graph().scopes[1].parent, Some(ScopeId::new(0)));
    assert_eq!(live.graph().nodes[2].name, "added");
    assert_eq!(live.graph().nodes[2].scope, ScopeId::new(1));
    assert!(!live.active(NodeId::new(1)));
    assert!(!live.edge_active(EdgeId::new(0)));
    assert_eq!(live.counters(), (3, 1, 2));

    live.grow(Growth {
        nodes: vec![Node {
            budget_explicit: false,
            scope: ScopeId::new(1),
            ..Node::new("later")
        }],
        ..Growth::default()
    })
    .map_err(|error| format!("{error:?}"))?;

    assert_eq!(live.graph().nodes[3].name, "later");
    assert_eq!(live.graph().nodes[3].scope, ScopeId::new(1));
    assert_eq!(live.counters(), (4, 1, 2));
    Ok(())
}

#[test]
fn growth_with_missing_scope_is_rejected_atomically() -> Result<(), String> {
    let mut live = checked_live_graph()?;
    let before = admitted_graph();
    let counters = live.counters();

    let error = match live.grow(Growth {
        nodes: vec![Node {
            budget_explicit: false,
            scope: ScopeId::new(9),
            ..Node::new("orphan")
        }],
        ..Growth::default()
    }) {
        Ok(()) => return Err("a node cannot reference an unknown scope".into()),
        Err(error) => error,
    };

    assert!(error.iter().any(|issue| issue.code == "UnknownScope"));
    assert_eq!(live.graph(), &before);
    assert_eq!(live.counters(), counters);
    Ok(())
}

#[test]
fn growth_with_cyclic_scope_references_is_rejected_atomically() -> Result<(), String> {
    let mut live = checked_live_graph()?;
    let before = admitted_graph();
    let counters = live.counters();

    let error = match live.grow(Growth {
        scopes: vec![
            Scope {
                name: "cycle-a".into(),
                parent: Some(ScopeId::new(2)),
            },
            Scope {
                name: "cycle-b".into(),
                parent: Some(ScopeId::new(1)),
            },
        ],
        ..Growth::default()
    }) {
        Ok(()) => return Err("scope parents must remain acyclic".into()),
        Err(error) => error,
    };

    assert!(error.iter().any(|issue| issue.code == "InvalidScope"));
    assert_eq!(live.graph(), &before);
    assert_eq!(live.counters(), counters);
    Ok(())
}
