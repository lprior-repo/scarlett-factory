use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Rule, Tier};

fn graph_with_nodes(count: u32) -> Graph {
    let mut graph = Graph::default();
    graph.nodes = (0..count)
        .map(|index| Node::new(format!("node-{index}")))
        .collect();
    graph.entries = vec![NodeId::new(0)];
    graph
}

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn has_code(graph: Graph, code: &'static str) -> bool {
    check(graph)
        .err()
        .is_some_and(|issues| issues.iter().any(|issue| issue.code == code))
}

#[test]
fn misattributed_edge_is_rejected_as_invalid_edge() {
    let mut graph = graph_with_nodes(3);
    graph.edges = vec![edge(0, 1, 2)];
    graph.nodes[0].groups = vec![Group::first(vec![EdgeId::new(0)])];

    assert!(has_code(graph, "InvalidEdge"));
}

#[test]
fn unowned_edge_is_rejected_as_invalid_edge() {
    let mut graph = graph_with_nodes(2);
    graph.edges = vec![edge(0, 0, 1)];

    assert!(has_code(graph, "InvalidEdge"));
}

#[test]
fn an_edge_owned_by_two_groups_is_rejected_as_duplicate_edge() {
    let mut graph = graph_with_nodes(3);
    graph.edges = vec![edge(0, 0, 1), edge(1, 0, 2)];
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(0)]),
    ];

    assert!(has_code(graph, "DuplicateEdge"));
}

#[test]
fn empty_group_is_rejected() {
    let mut graph = graph_with_nodes(1);
    graph.nodes[0].groups = vec![Group {
        tiers: Vec::new(),
        fallthrough_error: false,
    }];

    assert!(has_code(graph, "EmptyGroup"));
}

#[test]
fn empty_tier_is_rejected() {
    let mut graph = graph_with_nodes(1);
    graph.nodes[0].groups = vec![Group {
        tiers: vec![Tier {
            rule: Rule::First,
            edges: Vec::new(),
        }],
        fallthrough_error: false,
    }];

    assert!(has_code(graph, "EmptyGroup"));
}

#[test]
fn an_unconditional_arm_must_be_last_in_its_tier() {
    let mut graph = graph_with_nodes(3);
    let mut conditional = edge(1, 0, 2);
    conditional.when = Some("true".to_owned());
    graph.edges = vec![edge(0, 0, 1), conditional];
    graph.nodes[0].groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])];

    assert!(has_code(graph, "UnconditionalArm"));
}

#[test]
fn independent_groups_can_own_distinct_edges_simultaneously() {
    let mut graph = graph_with_nodes(3);
    graph.edges = vec![edge(0, 0, 1), edge(1, 0, 2)];
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];

    assert!(check(graph).is_ok());
}
