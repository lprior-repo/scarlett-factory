use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};

fn edge(id: u32, from: u32, to: u32, back: bool) -> Edge {
    let mut edge = Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to));
    edge.back = back;
    edge
}

fn graph(mut nodes: Vec<Node>, edges: Vec<Edge>) -> Graph {
    for (index, node) in nodes.iter_mut().enumerate() {
        let outgoing = edges
            .iter()
            .filter(|edge| edge.from == NodeId::new(index as u32))
            .map(|edge| edge.id)
            .collect::<Vec<_>>();
        node.groups = outgoing
            .into_iter()
            .map(|edge| Group::first(vec![edge]))
            .collect();
    }
    Graph {
        nodes,
        edges,
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    }
}

fn nodes(names: &[&str]) -> Vec<Node> {
    names.iter().map(|name| Node::new(*name)).collect()
}

fn warning_nodes(graph: Graph, code: &'static str) -> Vec<NodeId> {
    let checked = check(graph).unwrap_or_else(|errors| {
        panic!(
            "check failed: {}",
            errors
                .iter()
                .map(|issue| issue.code)
                .collect::<Vec<_>>()
                .join(", ")
        )
    });
    checked
        .warnings()
        .iter()
        .filter(|issue| issue.code == code)
        .filter_map(|issue| issue.node)
        .collect()
}

#[test]
fn disjoint_bounded_loop_sccs_linked_forward_warn_only_at_shared_exit() {
    let mut nodes = nodes(&[
        "entry",
        "left",
        "left-tail",
        "right",
        "right-tail",
        "exit",
        "outside",
    ]);
    for node in &mut nodes {
        node.max_firings = 3;
    }
    nodes[1].join = Join::Any;
    nodes[3].join = Join::Any;
    nodes[5].join = Join::All;
    let edges = vec![
        edge(0, 0, 1, false),
        edge(1, 1, 2, false),
        edge(2, 2, 1, true),
        edge(3, 2, 3, false),
        edge(4, 3, 4, false),
        edge(5, 4, 3, true),
        edge(6, 4, 5, false),
        edge(7, 0, 6, false),
        edge(8, 6, 5, false),
    ];

    assert_eq!(
        warning_nodes(graph(nodes, edges), "MixedLoopJoin"),
        vec![NodeId::new(5)]
    );
}

#[test]
fn ordinary_loop_headers_do_not_receive_mixed_join_warning() {
    let mut nodes = nodes(&[
        "entry",
        "left",
        "left-tail",
        "right",
        "right-tail",
        "exit",
        "outside",
    ]);
    for node in &mut nodes {
        node.max_firings = 3;
    }
    nodes[1].join = Join::Any;
    nodes[3].join = Join::Any;
    nodes[5].join = Join::All;
    let edges = vec![
        edge(0, 0, 1, false),
        edge(1, 1, 2, false),
        edge(2, 2, 1, true),
        edge(3, 2, 3, false),
        edge(4, 3, 4, false),
        edge(5, 4, 3, true),
        edge(6, 4, 5, false),
        edge(7, 0, 6, false),
        edge(8, 6, 5, false),
    ];

    let warnings = warning_nodes(graph(nodes, edges), "MixedLoopJoin");
    assert!(!warnings.contains(&NodeId::new(1)));
    assert!(!warnings.contains(&NodeId::new(3)));
}
