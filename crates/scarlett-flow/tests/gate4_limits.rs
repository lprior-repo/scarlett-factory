use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Scope, ScopeId};

fn graph_with_nodes(node_count: usize) -> Graph {
    let nodes = (0..node_count)
        .map(|index| Node::new(format!("node-{index}")))
        .collect();
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges: Vec::new(),
        scopes: vec![Scope {
            name: "root".to_owned(),
            parent: None,
        }],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new((node_count - 1) as u32)),
    }
}

fn graph_with_edges(edge_count: usize) -> Graph {
    let mut graph = graph_with_nodes(2);
    graph.edges = (0..edge_count)
        .map(|index| Edge::new(EdgeId::new(index as u32), NodeId::new(0), NodeId::new(1)))
        .collect();
    graph.nodes[0].groups = (0..edge_count)
        .map(|index| Group::first(vec![EdgeId::new(index as u32)]))
        .collect();
    graph
}

fn graph_with_scopes(scope_count: usize) -> Graph {
    let mut graph = graph_with_nodes(1);
    graph.scopes.extend((1..scope_count).map(|index| Scope {
        name: format!("scope-{index}"),
        parent: Some(ScopeId::new(0)),
    }));
    graph
}

fn has_code(issues: &[scarlett_flow::Issue], code: &str) -> bool {
    issues.iter().any(|issue| issue.code == code)
}

#[test]
fn graph_accepts_two_thousand_nodes() {
    let graph = graph_with_nodes(2_000);

    let checked = match check(graph) {
        Ok(checked) => checked,
        Err(issues) => panic!("unexpected node boundary issues: {issues:?}"),
    };

    assert_eq!(checked.graph().nodes.len(), 2_000);
}

#[test]
fn graph_rejects_two_thousand_and_one_nodes() {
    let graph = graph_with_nodes(2_001);

    let issues = match check(graph) {
        Ok(_) => panic!("the first node above the boundary must be rejected"),
        Err(issues) => issues,
    };

    assert!(has_code(&issues, "NodeLimit"));
}

#[test]
fn graph_accepts_ten_thousand_edges() {
    let graph = graph_with_edges(10_000);

    let checked = match check(graph) {
        Ok(checked) => checked,
        Err(issues) => panic!("unexpected edge boundary issues: {issues:?}"),
    };

    assert_eq!(checked.graph().edges.len(), 10_000);
}

#[test]
fn graph_rejects_ten_thousand_and_one_edges() {
    let graph = graph_with_edges(10_001);

    let issues = match check(graph) {
        Ok(_) => panic!("the first edge above the boundary must be rejected"),
        Err(issues) => issues,
    };

    assert!(has_code(&issues, "EdgeLimit"));
}

#[test]
fn graph_accepts_empty_edge_set() {
    let graph = graph_with_edges(0);

    let checked = match check(graph) {
        Ok(checked) => checked,
        Err(issues) => panic!("unexpected empty edge set issues: {issues:?}"),
    };

    assert!(checked.graph().edges.is_empty());
}

#[test]
fn node_limit_rejects_before_constructing_a_wide_edge_set() {
    let graph = graph_with_nodes(2_001);

    let issues = match check(graph) {
        Ok(_) => panic!("an oversized node table must fail admission"),
        Err(issues) => issues,
    };

    assert!(has_code(&issues, "NodeLimit"));
}

#[test]
fn graph_accepts_two_thousand_scopes_including_root() {
    let graph = graph_with_scopes(2_000);

    let checked = match check(graph) {
        Ok(checked) => checked,
        Err(issues) => panic!("unexpected scope boundary issues: {issues:?}"),
    };

    assert_eq!(checked.graph().scopes.len(), 2_000);
}

#[test]
fn graph_rejects_two_thousand_and_one_scopes() {
    let graph = graph_with_scopes(2_001);

    let issues = match check(graph) {
        Ok(_) => panic!("the first scope above the boundary must be rejected"),
        Err(issues) => issues,
    };

    assert!(has_code(&issues, "ScopeLimit"));
}
