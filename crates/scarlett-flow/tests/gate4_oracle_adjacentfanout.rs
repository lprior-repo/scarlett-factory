use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Node, NodeId, Scope};

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn fanout(name: &str, until: u32) -> Node {
    let mut node = Node::new(name);
    node.fanout = Some(Fanout {
        items: "input.items".into(),
        until: Some(NodeId::new(until)),
        max_parallel: 2,
        fail_fast: false,
    });
    node
}

fn graph(nodes: Vec<Node>, edges: Vec<Edge>, finish: u32) -> Graph {
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![Scope {
            name: "root".into(),
            parent: None,
        }],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(finish)),
    }
}

fn own(nodes: &mut [Node], from: u32, edge_ids: &[u32]) {
    nodes[from as usize].groups = vec![Group::first(
        edge_ids.iter().copied().map(EdgeId::new).collect(),
    )];
}

fn own_parallel(nodes: &mut [Node], from: u32, edge_ids: &[u32]) {
    nodes[from as usize].groups = edge_ids
        .iter()
        .copied()
        .map(|id| Group::first(vec![EdgeId::new(id)]))
        .collect();
}

#[test]
fn adjacent_fanouts_with_exclusive_exit_are_valid() {
    let mut nodes = vec![fanout("a", 1), fanout("b", 2), Node::new("c")];
    let edges = vec![edge(0, 0, 1), edge(1, 1, 2)];
    own(&mut nodes, 0, &[0]);
    own(&mut nodes, 1, &[1]);
    assert!(check(graph(nodes, edges, 2)).is_ok());
}

#[test]
fn adjacent_fanouts_with_nonempty_interiors_are_valid() {
    let mut nodes = vec![
        fanout("a", 2),
        Node::new("x"),
        fanout("b", 4),
        Node::new("y"),
        Node::new("c"),
    ];
    let edges = vec![edge(0, 0, 1), edge(1, 1, 2), edge(2, 2, 3), edge(3, 3, 4)];
    own(&mut nodes, 0, &[0]);
    own(&mut nodes, 1, &[1]);
    own(&mut nodes, 2, &[2]);
    own(&mut nodes, 3, &[3]);
    assert!(check(graph(nodes, edges, 4)).is_ok());
}

#[test]
fn nested_fanout_region_leak_outside_outer_region_is_rejected() {
    let mut nodes = vec![
        fanout("a", 2),
        Node::new("x"),
        fanout("b", 4),
        Node::new("y"),
        Node::new("c"),
        Node::new("outside"),
    ];
    let edges = vec![
        edge(0, 0, 1),
        edge(1, 1, 2),
        edge(2, 2, 3),
        edge(3, 3, 4),
        edge(4, 1, 5),
    ];
    own(&mut nodes, 0, &[0]);
    own_parallel(&mut nodes, 1, &[1, 4]);
    own(&mut nodes, 2, &[2]);
    own(&mut nodes, 3, &[3]);
    let result = check(graph(nodes, edges, 4));
    assert!(
        result
            .as_ref()
            .err()
            .is_some_and(|issues| issues.iter().any(|issue| issue.code == "InvalidRegion")),
        "unexpected verdict: {result:?}"
    );
}
