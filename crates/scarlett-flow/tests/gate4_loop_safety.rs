use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};

fn graph(nodes: Vec<Node>, edges: Vec<Edge>, entries: &[u32]) -> Graph {
    Graph {
        nodes,
        edges,
        scopes: vec![Default::default()],
        entries: entries.iter().copied().map(NodeId::new).collect(),
        finish: None,
        params: Default::default(),
        env: Default::default(),
    }
}

fn node(name: &str) -> Node {
    Node::new(name)
}

fn edge(id: u32, from: u32, to: u32, back: bool, restart: bool) -> Edge {
    let mut edge = Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to));
    edge.back = back;
    edge.restart = restart;
    edge
}

fn owned(mut nodes: Vec<Node>, edges: &[Edge]) -> Vec<Node> {
    for (index, node) in nodes.iter_mut().enumerate() {
        let owned = edges
            .iter()
            .filter(|edge| edge.from.as_usize() == index)
            .map(|edge| edge.id)
            .collect::<Vec<_>>();
        node.groups = owned.into_iter().map(|id| Group::first(vec![id])).collect();
    }
    nodes
}

fn codes(graph: Graph) -> Vec<&'static str> {
    match check(graph) {
        Ok(_) => Vec::new(),
        Err(issues) => issues.into_iter().map(|issue| issue.code).collect(),
    }
}

fn warning_codes(graph: Graph) -> Vec<&'static str> {
    match check(graph) {
        Ok(checked) => checked.warnings().iter().map(|issue| issue.code).collect(),
        Err(issues) => issues.into_iter().map(|issue| issue.code).collect(),
    }
}

#[test]
fn marked_finite_loop_is_accepted() {
    let mut nodes = vec![node("start"), node("header"), node("body"), node("done")];
    nodes[1].join = Join::Any;
    nodes[2].max_firings = 3;
    let edges = vec![
        edge(0, 0, 1, false, false),
        edge(1, 1, 2, false, false),
        edge(2, 2, 1, true, false),
        edge(3, 2, 3, false, false),
    ];
    nodes = owned(nodes, &edges);
    let result = check(graph(nodes, edges, &[0]));
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn unmarked_subcycle_inside_marked_scc_is_rejected() {
    let mut nodes = vec![node("start"), node("header"), node("body"), node("inner")];
    nodes[1].join = Join::Any;
    nodes[2].join = Join::Any;
    nodes[3].join = Join::Any;
    nodes[2].max_firings = 3;
    nodes[3].max_firings = 3;
    let edges = vec![
        edge(0, 0, 1, false, false),
        edge(1, 1, 2, false, false),
        edge(2, 2, 1, true, false),
        edge(3, 2, 3, false, false),
        edge(4, 3, 1, false, false),
    ];
    nodes = owned(nodes, &edges);
    let result = codes(graph(nodes, edges, &[0]));
    assert!(result.contains(&"UnmarkedCycle"), "{result:?}");
}

#[test]
fn loop_node_without_finite_firing_limit_is_rejected() {
    let mut nodes = vec![node("start"), node("header"), node("body")];
    nodes[2].max_firings = 0;
    let edges = vec![
        edge(0, 0, 1, false, false),
        edge(1, 1, 2, false, false),
        edge(2, 2, 1, true, false),
    ];
    nodes = owned(nodes, &edges);
    let result = codes(graph(nodes, edges, &[0]));
    assert!(result.contains(&"LoopBudget"), "{result:?}");
}

#[test]
fn self_loop_is_rejected() {
    let mut nodes = vec![node("start"), node("body")];
    nodes[1].max_firings = 3;
    let edges = vec![edge(0, 0, 1, false, false), edge(1, 1, 1, false, false)];
    nodes = owned(nodes, &edges);
    let result = codes(graph(nodes, edges, &[0]));
    assert!(result.contains(&"UnmarkedCycle"), "{result:?}");
}

#[test]
fn loop_head_must_use_any_join() {
    let mut nodes = vec![node("start"), node("round")];
    nodes[1].join = Join::All;
    nodes[1].max_firings = 3;
    let edges = vec![edge(0, 0, 1, false, false), edge(1, 1, 1, true, false)];
    nodes = owned(nodes, &edges);
    let result = codes(graph(nodes, edges, &[0]));
    assert!(result.contains(&"LoopJoin"), "{result:?}");
}

#[test]
fn restart_edge_does_not_create_a_cycle() {
    let mut nodes = vec![node("start"), node("fresh")];
    let edges = vec![edge(0, 0, 1, false, true)];
    nodes = owned(nodes, &edges);
    assert!(check(graph(nodes, edges, &[0])).is_ok());
}

#[test]
fn single_self_loop_header_with_ordinary_entry_has_no_mixed_loop_join() {
    let mut nodes = vec![node("start"), node("header"), node("done")];
    nodes[1].join = Join::Any;
    nodes[1].max_firings = 3;
    let edges = vec![
        edge(0, 0, 1, false, false),
        edge(1, 1, 1, true, false),
        edge(2, 1, 2, false, false),
    ];
    nodes = owned(nodes, &edges);
    let result = codes(graph(nodes, edges, &[0]));
    assert!(!result.contains(&"MixedLoopJoin"), "{result:?}");
}

#[test]
fn loop_exit_joined_with_outside_path_is_mixed_loop_join() {
    let mut nodes = vec![node("start"), node("header"), node("body"), node("join")];
    nodes[1].join = Join::Any;
    nodes[2].max_firings = 3;
    nodes[3].join = Join::All;
    let edges = vec![
        edge(0, 0, 1, false, false),
        edge(1, 1, 2, false, false),
        edge(2, 2, 1, true, false),
        edge(3, 2, 3, false, false),
        edge(4, 0, 3, false, false),
    ];
    nodes = owned(nodes, &edges);
    let result = warning_codes(graph(nodes, edges, &[0]));
    assert!(result.contains(&"MixedLoopJoin"), "{result:?}");
    assert_eq!(
        result
            .iter()
            .filter(|code| **code == "MixedLoopJoin")
            .count(),
        1,
        "{result:?}"
    );

    let mut nodes = vec![
        node("start"),
        node("header"),
        node("body"),
        node("join"),
        node("after"),
    ];
    nodes[1].join = Join::Any;
    nodes[2].max_firings = 3;
    nodes[3].join = Join::All;
    let edges = vec![
        edge(0, 0, 1, false, false),
        edge(1, 1, 2, false, false),
        edge(2, 2, 1, true, false),
        edge(3, 2, 3, false, false),
        edge(4, 0, 3, false, false),
        edge(5, 3, 4, false, false),
    ];
    let warnings = warning_codes(graph(owned(nodes, &edges), edges, &[0]));
    assert_eq!(
        warnings
            .iter()
            .filter(|code| **code == "MixedLoopJoin")
            .count(),
        1,
        "{warnings:?}"
    );
}
