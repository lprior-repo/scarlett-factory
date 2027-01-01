use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Growth, LiveGraph, Node, NodeId, Scope};
use scarlett_flow::ids::ScopeId;
use scarlett_flow::limits::MAX_GRAPH_EDGES;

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

fn live_graph() -> LiveGraph {
    let checked = match check(admitted_graph()) {
        Ok(graph) => graph,
        Err(issues) => panic!("fixture graph must check: {issues:?}"),
    };
    LiveGraph::new(checked)
}

#[test]
fn rejects_edges_over_cap_without_rejecting_nodes() {
    let mut live = live_graph();
    let before = match check(admitted_graph()) {
        Ok(graph) => graph,
        Err(issues) => panic!("fixture graph must check: {issues:?}"),
    };
    let before_counters = live.counters();
    let mut growth = Growth::default();
    growth.nodes.push(Node::new("added"));
    for id in 1..=(MAX_GRAPH_EDGES as u32) {
        growth
            .edges
            .push(Edge::new(EdgeId::new(id), NodeId::new(0), NodeId::new(2)));
    }

    let issues = match live.grow(growth) {
        Ok(()) => panic!("edge growth beyond the cap must be rejected"),
        Err(issues) => issues,
    };

    assert!(issues.iter().any(|issue| issue.code == "EdgeLimit"));
    assert_eq!(before.graph().nodes.len(), 2);
    assert_eq!(live.graph(), before.graph());
    assert_eq!(live.counters(), before_counters);
}

#[test]
fn rejected_withdrawal_and_scope_creation_leave_both_unchanged() {
    let mut live = live_graph();
    let before = match check(admitted_graph()) {
        Ok(graph) => graph,
        Err(issues) => panic!("fixture graph must check: {issues:?}"),
    };
    let before_counters = live.counters();

    let issues = match live.grow(Growth {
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
        nodes: vec![Node {
            budget_explicit: false,
            scope: ScopeId::new(1),
            ..Node::new("added")
        }],
        withdraw_nodes: vec![NodeId::new(1)],
        ..Growth::default()
    }) {
        Ok(()) => panic!("cyclic scope growth must be rejected atomically"),
        Err(issues) => issues,
    };

    assert!(issues.iter().any(|issue| issue.code == "InvalidScope"));
    assert_eq!(live.graph(), before.graph());
    assert_eq!(live.counters(), before_counters);
    assert!(live.active(NodeId::new(1)));
    assert_eq!(live.graph().scopes.len(), 1);
}
