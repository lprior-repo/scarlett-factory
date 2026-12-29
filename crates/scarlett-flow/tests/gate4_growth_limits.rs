use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Growth, LiveGraph, Node, NodeId, ScopeId};
use scarlett_flow::limits::{MAX_GRAPH_EDGES, MAX_GRAPH_NODES};

fn base_graph() -> Graph {
    let mut graph = Graph::default();
    graph.nodes.push(Node::new("root"));
    graph.entries.push(NodeId::new(0));
    graph.finish = Some(NodeId::new(0));
    graph
}

fn live_graph() -> LiveGraph {
    let checked = match check(base_graph()) {
        Ok(graph) => graph,
        Err(issues) => panic!("base graph must check: {issues:?}"),
    };
    LiveGraph::new(checked)
}

fn node(name: &str) -> Node {
    let mut value = Node::new(name);
    value.scope = ScopeId::new(0);
    value
}

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

#[test]
fn growth_over_max_nodes_is_atomic_after_valid_prefix() {
    let mut live = live_graph();
    let before_graph = live.graph().clone();
    let before_incoming: Vec<_> = live.incoming(NodeId::new(0)).map(|item| item.id).collect();
    let before_counters = live.counters();
    let before_names: Vec<_> = live
        .graph()
        .nodes
        .iter()
        .map(|item| item.name.clone())
        .collect();

    let mut growth = Growth::default();
    growth.nodes.push(node("valid-prefix"));
    for index in 1..=MAX_GRAPH_NODES {
        growth.nodes.push(node(&format!("limit-{index}")));
    }

    let issues = match live.grow(growth) {
        Ok(()) => panic!("growth beyond the node limit must fail"),
        Err(issues) => issues,
    };
    assert!(issues.iter().any(|issue| issue.code == "NodeLimit"));
    assert_eq!(live.graph(), &before_graph);
    assert_eq!(
        live.incoming(NodeId::new(0))
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        before_incoming
    );
    assert_eq!(live.counters(), before_counters);
    assert_eq!(
        live.graph()
            .nodes
            .iter()
            .map(|item| item.name.clone())
            .collect::<Vec<_>>(),
        before_names
    );
}

#[test]
fn growth_over_max_edges_is_atomic_after_valid_prefix() {
    let mut live = live_graph();
    let before_graph = live.graph().clone();
    let before_incoming: Vec<_> = live.incoming(NodeId::new(0)).map(|item| item.id).collect();
    let before_counters = live.counters();
    let before_names: Vec<_> = live
        .graph()
        .nodes
        .iter()
        .map(|item| item.name.clone())
        .collect();

    let mut growth = Growth::default();
    growth.nodes.push(node("valid-target"));
    growth.edges.push(edge(0, 0, 1));
    for id in 1..=MAX_GRAPH_EDGES as u32 {
        growth.edges.push(edge(id, 0, 1));
    }

    let issues = match live.grow(growth) {
        Ok(()) => panic!("growth beyond the edge limit must fail"),
        Err(issues) => issues,
    };
    assert!(issues.iter().any(|issue| issue.code == "EdgeLimit"));
    assert_eq!(live.graph(), &before_graph);
    assert_eq!(
        live.incoming(NodeId::new(0))
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        before_incoming
    );
    assert_eq!(live.counters(), before_counters);
    assert_eq!(
        live.graph()
            .nodes
            .iter()
            .map(|item| item.name.clone())
            .collect::<Vec<_>>(),
        before_names
    );
}

#[test]
fn stale_withdrawal_id_after_valid_items_is_atomic() {
    let mut live = live_graph();
    let before_graph = live.graph().clone();
    let before_incoming: Vec<_> = live.incoming(NodeId::new(0)).map(|item| item.id).collect();
    let before_counters = live.counters();
    let before_names: Vec<_> = live
        .graph()
        .nodes
        .iter()
        .map(|item| item.name.clone())
        .collect();

    let mut growth = Growth::default();
    growth.nodes.push(node("valid-prefix"));
    growth.withdraw_nodes.push(NodeId::new(99));

    let issues = match live.grow(growth) {
        Ok(()) => panic!("stale withdrawal id must fail"),
        Err(issues) => issues,
    };
    assert!(issues.iter().any(|issue| issue.code == "UnknownNode"));
    assert_eq!(live.graph(), &before_graph);
    assert_eq!(
        live.incoming(NodeId::new(0))
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        before_incoming
    );
    assert_eq!(live.counters(), before_counters);
    assert_eq!(
        live.graph()
            .nodes
            .iter()
            .map(|item| item.name.clone())
            .collect::<Vec<_>>(),
        before_names
    );
}

#[test]
fn incorrect_reference_after_valid_items_is_atomic() {
    let mut live = live_graph();
    let before_graph = live.graph().clone();
    let before_incoming: Vec<_> = live.incoming(NodeId::new(0)).map(|item| item.id).collect();
    let before_counters = live.counters();
    let before_names: Vec<_> = live
        .graph()
        .nodes
        .iter()
        .map(|item| item.name.clone())
        .collect();

    let mut growth = Growth::default();
    growth.nodes.push(node("valid-prefix"));
    growth.edges.push(edge(1, 0, 99));

    let issues = match live.grow(growth) {
        Ok(()) => panic!("an edge with an unknown target must fail"),
        Err(issues) => issues,
    };
    assert!(issues.iter().any(|issue| issue.code == "UnknownNode"));
    assert_eq!(live.graph(), &before_graph);
    assert_eq!(
        live.incoming(NodeId::new(0))
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        before_incoming
    );
    assert_eq!(live.counters(), before_counters);
    assert_eq!(
        live.graph()
            .nodes
            .iter()
            .map(|item| item.name.clone())
            .collect::<Vec<_>>(),
        before_names
    );
}

#[test]
fn deeply_nested_new_config_is_rejected_atomically() {
    let mut live = live_graph();
    let before_graph = live.graph().clone();
    let before_incoming: Vec<_> = live.incoming(NodeId::new(0)).map(|item| item.id).collect();
    let before_counters = live.counters();
    let before_names: Vec<_> = live
        .graph()
        .nodes
        .iter()
        .map(|item| item.name.clone())
        .collect();

    let mut config = serde_json::Value::Null;
    for _ in 0..8_000 {
        config = serde_json::Value::Array(vec![config]);
    }
    let mut adversarial = node("adversarial-config");
    adversarial.config = config;

    let mut growth = Growth::default();
    growth.nodes.push(node("valid-prefix"));
    growth.nodes.push(adversarial);

    let issues = match live.grow(growth) {
        Ok(()) => panic!("deeply nested newly owned config must fail"),
        Err(issues) => issues,
    };
    assert!(issues.iter().any(|issue| issue.code == "InvalidSettings"));
    assert_eq!(live.graph(), &before_graph);
    assert_eq!(
        live.incoming(NodeId::new(0))
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        before_incoming
    );
    assert_eq!(live.counters(), before_counters);
    assert_eq!(
        live.graph()
            .nodes
            .iter()
            .map(|item| item.name.clone())
            .collect::<Vec<_>>(),
        before_names
    );
}
