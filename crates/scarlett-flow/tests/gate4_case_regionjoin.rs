use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId, Scope};

fn node(name: &str) -> Node {
    Node::new(name)
}

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn own(nodes: &mut [Node], from: u32, ids: &[u32]) {
    nodes[from as usize].groups =
        vec![Group::first(ids.iter().copied().map(EdgeId::new).collect())];
}

fn own_parallel(nodes: &mut [Node], from: u32, ids: &[u32]) {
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

fn graph(nodes: Vec<Node>, edges: Vec<Edge>) -> Graph {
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
        finish: Some(NodeId::new(4)),
    }
}

#[test]
fn outside_branch_can_join_fanout_exit() {
    let mut nodes = vec![
        node("entry"),
        fanout("fan", 4),
        node("independent"),
        node("body"),
        node("exit"),
    ];
    nodes[4].join = Join::All;
    let edges = vec![
        edge(0, 0, 1),
        edge(1, 0, 2),
        edge(2, 1, 3),
        edge(3, 3, 4),
        edge(4, 2, 4),
    ];
    own_parallel(&mut nodes, 0, &[0, 1]);
    own(&mut nodes, 1, &[2]);
    own(&mut nodes, 2, &[4]);
    own(&mut nodes, 3, &[3]);
    let result = check(graph(nodes, edges));
    assert!(result.is_ok(), "unexpected rejection: {result:?}");
}

#[test]
fn outside_branch_cannot_enter_fanout_interior() {
    let mut nodes = vec![
        node("entry"),
        fanout("fan", 4),
        node("independent"),
        node("body"),
        node("exit"),
    ];
    nodes[4].join = Join::All;
    let edges = vec![
        edge(0, 0, 1),
        edge(1, 0, 2),
        edge(2, 1, 3),
        edge(3, 3, 4),
        edge(4, 2, 3),
    ];
    own_parallel(&mut nodes, 0, &[0, 1]);
    own(&mut nodes, 1, &[2]);
    own(&mut nodes, 2, &[4]);
    own(&mut nodes, 3, &[3]);
    let result = check(graph(nodes, edges));
    assert!(
        result
            .as_ref()
            .err()
            .is_some_and(|issues| issues.iter().any(|issue| issue.code == "InvalidRegion")),
        "unexpected verdict: {result:?}"
    );
}
