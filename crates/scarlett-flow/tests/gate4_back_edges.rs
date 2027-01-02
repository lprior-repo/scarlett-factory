use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};

fn node(name: &str) -> Node {
    Node::new(name)
}

fn edge(id: u32, from: u32, to: u32, back: bool) -> Edge {
    let mut edge = Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to));
    edge.back = back;
    edge
}

fn graph(mut nodes: Vec<Node>, edges: Vec<Edge>, entries: &[u32]) -> Graph {
    for (index, node) in nodes.iter_mut().enumerate() {
        let owned = edges
            .iter()
            .filter(|edge| edge.from.as_usize() == index)
            .map(|edge| edge.id)
            .collect::<Vec<_>>();
        node.groups = owned
            .into_iter()
            .map(|edge_id| Group::first(vec![edge_id]))
            .collect();
    }
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![Default::default()],
        entries: entries.iter().copied().map(NodeId::new).collect(),
        finish: None,
    }
}

fn codes(
    result: Result<scarlett_flow::CheckedGraph, Vec<scarlett_flow::Issue>>,
) -> Vec<&'static str> {
    result
        .err()
        .unwrap_or_default()
        .into_iter()
        .map(|issue| issue.code)
        .collect()
}

#[test]
fn spurious_back_mark_is_rejected() {
    let nodes = vec![node("entry"), node("finish")];
    let edges = vec![edge(0, 0, 1, true)];

    assert!(codes(check(graph(nodes, edges, &[0]))).contains(&"InvalidEdge"));
}

#[test]
fn multiple_back_edges_in_one_bounded_loop_are_accepted() {
    let mut nodes = vec![node("entry"), node("round"), node("branch")];
    for node in &mut nodes {
        node.join = Join::Any;
        node.max_firings = 3;
    }
    let edges = vec![
        edge(0, 0, 1, false),
        edge(1, 1, 0, true),
        edge(2, 1, 2, false),
        edge(3, 2, 1, true),
    ];

    assert!(check(graph(nodes, edges, &[0])).is_ok());
}

#[test]
fn nested_bounded_loops_are_accepted() {
    let mut nodes = vec![
        node("outer"),
        node("inner_entry"),
        node("inner_exit"),
        node("outer_exit"),
    ];
    for node in &mut nodes {
        node.join = Join::Any;
        node.max_firings = 4;
    }
    let edges = vec![
        edge(0, 0, 1, false),
        edge(1, 1, 2, false),
        edge(2, 2, 1, true),
        edge(3, 2, 3, false),
        edge(4, 3, 0, true),
    ];

    assert!(check(graph(nodes, edges, &[0])).is_ok());
}

#[test]
fn generation_reentry_requires_any_join_at_the_back_target() {
    let mut nodes = vec![node("entry"), node("round")];
    nodes[0].join = Join::Any;
    nodes[1].join = Join::Any;
    nodes[1].max_firings = 3;
    let edges = vec![edge(0, 0, 1, false), edge(1, 1, 0, true)];

    assert!(check(graph(nodes, edges, &[0])).is_ok());
}

#[test]
fn entry_with_back_edge_is_valid_when_the_entry_join_is_any() {
    let mut nodes = vec![node("entry"), node("body")];
    nodes[0].join = Join::Any;
    nodes[1].join = Join::Any;
    nodes[0].max_firings = 3;
    nodes[1].max_firings = 3;
    let edges = vec![edge(0, 0, 1, false), edge(1, 1, 0, true)];

    assert!(check(graph(nodes, edges, &[0])).is_ok());
}

#[test]
fn a_bounded_loop_accepts_the_minimum_firing_limit() {
    let mut nodes = vec![node("entry"), node("round")];
    nodes[0].join = Join::Any;
    nodes[1].join = Join::Any;
    nodes[1].max_firings = 1;
    let edges = vec![edge(0, 0, 1, false), edge(1, 1, 0, true)];

    assert!(check(graph(nodes, edges, &[0])).is_ok());
}

#[test]
fn ordinary_loop_header_has_no_mixed_join_warning() -> Result<(), String> {
    let mut nodes = vec![node("entry"), node("outside"), node("round"), node("turn")];
    for node in &mut nodes {
        node.join = Join::Any;
        node.max_firings = 3;
    }
    let edges = vec![
        edge(0, 0, 1, false),
        edge(1, 1, 2, false),
        edge(2, 2, 3, false),
        edge(3, 3, 2, true),
    ];
    let result = check(graph(nodes, edges, &[0]));
    assert!(result.is_ok(), "unexpected rejection: {result:?}");
    let checked = match result {
        Ok(checked) => checked,
        Err(_) => return Err("checked above".to_owned()),
    };

    assert!(
        checked
            .warnings()
            .iter()
            .all(|issue| issue.code != "MixedLoopJoin"),
        "warnings: {:?}",
        checked.warnings()
    );
    Ok(())
}

#[test]
fn direct_loop_exit_mixed_with_outside_join_warns() -> Result<(), String> {
    let mut nodes = vec![node("entry"), node("loop"), node("exit"), node("outside")];
    for node in &mut nodes {
        node.join = Join::Any;
        node.max_firings = 3;
    }
    let edges = vec![
        edge(0, 0, 1, false),
        edge(1, 1, 1, true),
        edge(2, 1, 2, false),
        edge(3, 0, 3, false),
        edge(4, 3, 2, false),
    ];
    let result = check(graph(nodes, edges, &[0]));
    assert!(result.is_ok(), "unexpected rejection: {result:?}");
    let checked = match result {
        Ok(checked) => checked,
        Err(_) => return Err("checked above".to_owned()),
    };
    assert!(
        checked
            .warnings()
            .iter()
            .any(|issue| issue.code == "MixedLoopJoin"),
        "warnings: {:?}",
        checked.warnings()
    );
    Ok(())
}

#[test]
fn outside_parent_is_distinct_from_the_loop_component() -> Result<(), String> {
    let mut nodes = vec![node("parent"), node("loop"), node("child")];
    nodes[1].join = Join::Any;
    nodes[1].max_firings = 3;
    let edges = vec![
        edge(0, 0, 1, false),
        edge(1, 1, 1, true),
        edge(2, 1, 2, false),
    ];
    let checked = match check(graph(nodes, edges, &[0])) {
        Ok(checked) => checked,
        Err(_) => return Err("parent path does not invalidate loop".to_owned()),
    };

    assert!(checked
        .warnings()
        .iter()
        .all(|issue| issue.node != Some(NodeId::new(0))));
    Ok(())
}
