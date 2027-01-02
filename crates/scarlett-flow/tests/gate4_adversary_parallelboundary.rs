use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Node, NodeId};

fn node(name: &str) -> Node {
    Node::new(name)
}

fn edge(id: u32, from: u32, to: u32, back: bool) -> Edge {
    let mut edge = Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to));
    edge.back = back;
    edge
}

fn graph(mut nodes: Vec<Node>, edges: Vec<Edge>, finish: u32) -> Graph {
    for (index, node) in nodes.iter_mut().enumerate() {
        let owned = edges
            .iter()
            .filter(|edge| edge.from.as_usize() == index)
            .map(|edge| edge.id)
            .collect::<Vec<_>>();
        if !owned.is_empty() {
            node.groups = owned
                .into_iter()
                .map(|edge_id| Group::first(vec![edge_id]))
                .collect();
        }
    }
    nodes[0].fanout = Some(Fanout {
        items: "input.items".into(),
        until: Some(NodeId::new(4)),
        max_parallel: 2,
        fail_fast: false,
    });
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(finish)),
    }
}

fn nested_back_edge_graph(with_bypass: bool) -> Graph {
    let mut body = node("body");
    body.join = scarlett_flow::graph::Join::Any;
    body.max_firings = 3;
    let mut loop_target = node("loop_target");
    loop_target.join = scarlett_flow::graph::Join::Any;
    loop_target.max_firings = 3;
    let mut nodes = vec![
        node("fanout"),
        body,
        loop_target,
        node("inner_exit"),
        node("exit"),
    ];
    let mut edges = vec![
        edge(0, 0, 1, false),
        edge(1, 1, 2, false),
        edge(2, 2, 1, true),
        edge(3, 2, 3, false),
        edge(4, 3, 4, false),
    ];
    if with_bypass {
        nodes.push(node("bypass_terminal"));
        let mut bypass = edge(5, 1, 5, false);
        bypass.when = Some("input.bypass".into());
        edges.push(bypass);
        nodes[1].groups = vec![Group::first(vec![EdgeId::new(5), EdgeId::new(1)])];
    }
    graph(nodes, edges, if with_bypass { 5 } else { 4 })
}

#[test]
fn fanout_accepts_nested_bounded_back_edge_with_sole_exit() {
    let result = check(nested_back_edge_graph(false));
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn fanout_rejects_conditional_bypass_terminal() {
    let errors =
        check(nested_back_edge_graph(true)).expect_err("conditional bypass must fail validation");
    assert!(
        errors.iter().any(|issue| issue.code == "InvalidRegion"),
        "{errors:?}"
    );
}
