use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Node, NodeId};

const EXIT: usize = 4;
const SINK: usize = 5;
const PAIRS: [(usize, usize); 10] = [
    (0, 1),
    (0, 2),
    (0, 3),
    (0, 4),
    (1, 2),
    (1, 3),
    (1, 4),
    (2, 3),
    (2, 4),
    (3, 4),
];

fn edge(id: usize, from: usize, to: usize) -> Edge {
    Edge::new(
        EdgeId::new(id as u32),
        NodeId::new(from as u32),
        NodeId::new(to as u32),
    )
}

fn graph(mask: u16) -> Graph {
    let mut nodes: Vec<Node> = (0..=SINK)
        .map(|id| Node::new(format!("node{id}")))
        .collect();
    nodes[0].fanout = Some(Fanout {
        items: "${{ input.items }}".to_owned(),
        until: Some(NodeId::new(EXIT as u32)),
        max_parallel: 2,
        fail_fast: false,
    });
    let mut edges = Vec::new();
    for (bit, &(from, to)) in PAIRS.iter().enumerate() {
        if mask & (1 << bit) != 0 {
            edges.push(edge(edges.len(), from, to));
        }
    }
    for (position, node) in nodes.iter_mut().enumerate() {
        let outgoing: Vec<EdgeId> = edges
            .iter()
            .filter(|candidate| candidate.from == NodeId::new(position as u32))
            .map(|candidate| candidate.id)
            .collect();
        node.groups = outgoing
            .into_iter()
            .map(|edge_id| Group::first(vec![edge_id]))
            .collect();
    }
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![scarlett_flow::graph::Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(EXIT as u32)),
    }
}

fn oracle(mask: u16) -> bool {
    let mut outgoing = vec![Vec::new(); EXIT + 1];
    let mut incoming = vec![Vec::new(); EXIT + 1];
    for (bit, &(from, to)) in PAIRS.iter().enumerate() {
        if mask & (1 << bit) != 0 {
            outgoing[from].push(to);
            incoming[to].push(from);
        }
    }
    let mut reachable = [false; EXIT + 1];
    let mut pending = vec![0];
    while let Some(node) = pending.pop() {
        if reachable[node] {
            continue;
        }
        reachable[node] = true;
        if node != EXIT {
            pending.extend(outgoing[node].iter().copied());
        }
    }
    if reachable[EXIT] == false {
        return false;
    }
    for node in 1..EXIT {
        if reachable[node] && incoming[node].iter().any(|from| !reachable[*from]) {
            return false;
        }
    }
    for node in 0..EXIT {
        if reachable[node] && outgoing[node].is_empty() {
            return false;
        }
    }
    true
}

#[test]
fn bounded_forward_dags_match_region_admission() {
    for mask in 0..(1u16 << PAIRS.len()) {
        let result = check(graph(mask));
        let admitted = result.is_ok();
        assert_eq!(
            admitted,
            oracle(mask),
            "mask {mask:010b}, errors: {:?}",
            result.err()
        );
    }
}

#[test]
fn unrelated_dead_ends_do_not_change_canonical_region_result() {
    let base = graph((1 << 0) | (1 << 4) | (1 << 7) | (1 << 9));
    let mut variant = graph((1 << 0) | (1 << 4) | (1 << 7) | (1 << 9));
    variant.nodes.push(Node::new("unrelated"));
    variant.nodes.push(Node::new("dead_end"));
    variant.edges.push(edge(variant.edges.len(), 6, 7));
    let unrelated_edge = variant
        .edges
        .last()
        .map(|edge| edge.id)
        .unwrap_or(EdgeId::new(u32::MAX));
    variant.nodes[6].groups = vec![Group::first(vec![unrelated_edge])];
    assert_eq!(check(base).is_ok(), check(variant).is_ok());
}

#[test]
fn ordinary_exit_merge_is_distinct_from_interior_crossing() {
    let mut merge = graph((1 << 0) | (1 << 4) | (1 << 7) | (1 << 9));
    merge.nodes.push(Node::new("merge"));
    merge.edges.push(edge(merge.edges.len(), 6, EXIT));
    let merge_edge = merge
        .edges
        .last()
        .map(|edge| edge.id)
        .unwrap_or(EdgeId::new(u32::MAX));
    merge.nodes[6].groups = vec![Group::first(vec![merge_edge])];
    assert!(check(merge).is_ok());

    let mut crossing = graph((1 << 0) | (1 << 4) | (1 << 7) | (1 << 9));
    crossing.nodes.push(Node::new("crossing"));
    crossing.edges.push(edge(crossing.edges.len(), 6, 2));
    let crossing_edge = crossing
        .edges
        .last()
        .map(|edge| edge.id)
        .unwrap_or(EdgeId::new(u32::MAX));
    crossing.nodes[6].groups = vec![Group::first(vec![crossing_edge])];
    assert!(check(crossing).is_err());
}
