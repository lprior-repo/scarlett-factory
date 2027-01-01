use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Node, NodeId};

fn graph(nodes: Vec<Node>, edges: Vec<Edge>, entries: Vec<NodeId>, finish: NodeId) -> Graph {
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![scarlett_flow::graph::Scope {
            name: "root".into(),
            parent: None,
        }],
        entries,
        finish: Some(finish),
    }
}

fn node(name: &str) -> Node {
    Node::new(name)
}

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn owned(nodes: &mut [Node], from: u32, ids: &[u32]) {
    nodes[from as usize].groups = ids
        .iter()
        .copied()
        .map(|id| Group::first(vec![EdgeId::new(id)]))
        .collect();
}

fn fanout(name: &str, until: u32) -> Node {
    let mut value = node(name);
    value.fanout = Some(Fanout {
        items: "input.items".into(),
        until: Some(NodeId::new(until)),
        max_parallel: 2,
        fail_fast: false,
    });
    value
}

#[test]
fn legal_bounded_fanout_has_one_exit() {
    let mut nodes = vec![fanout("fan", 3), node("left"), node("right"), node("exit")];
    let edges = vec![edge(0, 0, 1), edge(1, 0, 2), edge(2, 1, 3), edge(3, 2, 3)];
    owned(&mut nodes, 0, &[0, 1]);
    owned(&mut nodes, 1, &[2]);
    owned(&mut nodes, 2, &[3]);
    assert!(check(graph(nodes, edges, vec![NodeId::new(0)], NodeId::new(3))).is_ok());
}

#[test]
fn until_cannot_bypass_to_sink() {
    let mut nodes = vec![fanout("fan", 2), node("work"), node("exit"), node("sink")];
    let edges = vec![edge(0, 0, 1), edge(1, 0, 2), edge(2, 1, 2), edge(3, 1, 3)];
    owned(&mut nodes, 0, &[0, 1]);
    owned(&mut nodes, 1, &[2, 3]);
    let errors = check(graph(nodes, edges, vec![NodeId::new(0)], NodeId::new(2)))
        .expect_err("bypass must be rejected");
    assert!(errors.iter().any(|issue| issue.code == "InvalidRegion"));
}

#[test]
fn until_cannot_bypass_outside_region() {
    let mut nodes = vec![
        fanout("fan", 2),
        node("work"),
        node("exit"),
        node("outside"),
    ];
    let edges = vec![edge(0, 0, 1), edge(1, 0, 2), edge(2, 1, 2), edge(3, 1, 3)];
    owned(&mut nodes, 0, &[0, 1]);
    owned(&mut nodes, 1, &[2, 3]);
    let errors = check(graph(nodes, edges, vec![NodeId::new(0)], NodeId::new(3)))
        .expect_err("outside branch must be rejected");
    assert!(errors.iter().any(|issue| issue.code == "InvalidRegion"));
}

#[test]
fn incoming_edge_crossing_fanout_boundary_is_rejected() {
    let mut nodes = vec![node("entry"), fanout("fan", 3), node("work"), node("exit")];
    let edges = vec![edge(0, 0, 1), edge(1, 1, 2), edge(2, 2, 3), edge(3, 0, 2)];
    owned(&mut nodes, 0, &[0, 3]);
    owned(&mut nodes, 1, &[1]);
    owned(&mut nodes, 2, &[2]);
    let errors = check(graph(nodes, edges, vec![NodeId::new(0)], NodeId::new(3)))
        .expect_err("crossing incoming edge must be rejected");
    assert!(errors.iter().any(|issue| issue.code == "InvalidRegion"));
}

#[test]
fn reachable_diamond_region_is_admitted() {
    let mut nodes = vec![
        fanout("fan", 4),
        node("left"),
        node("right"),
        node("join"),
        node("exit"),
    ];
    let edges = vec![
        edge(0, 0, 1),
        edge(1, 0, 2),
        edge(2, 1, 3),
        edge(3, 2, 3),
        edge(4, 3, 4),
    ];
    owned(&mut nodes, 0, &[0, 1]);
    owned(&mut nodes, 1, &[2]);
    owned(&mut nodes, 2, &[3]);
    owned(&mut nodes, 3, &[4]);
    assert!(check(graph(nodes, edges, vec![NodeId::new(0)], NodeId::new(4))).is_ok());
}

#[test]
fn unreachable_until_is_rejected_by_typed_admission() {
    let mut nodes = vec![fanout("fan", 3), node("work"), node("exit"), node("until")];
    let edges = vec![edge(0, 0, 1), edge(1, 1, 2)];
    owned(&mut nodes, 0, &[0]);
    owned(&mut nodes, 1, &[1]);
    let errors = check(graph(nodes, edges, vec![NodeId::new(0)], NodeId::new(2)))
        .expect_err("unreachable until must be rejected");
    assert!(errors.iter().any(|issue| issue.code == "InvalidRegion"));
}
