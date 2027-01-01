use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};

fn edge(id: u32, from: u32, to: u32, back: bool) -> Edge {
    let mut edge = Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to));
    edge.back = back;
    edge
}

fn graph(nodes: usize, edges: Vec<Edge>) -> Graph {
    let mut nodes = (0..nodes)
        .map(|index| {
            let mut node = Node::new(format!("n{index}"));
            node.join = Join::Any;
            node.max_firings = 3;
            node
        })
        .collect::<Vec<_>>();
    for (index, node) in nodes.iter_mut().enumerate() {
        node.groups = edges
            .iter()
            .filter(|edge| edge.from.as_usize() == index)
            .map(|edge| Group::first(vec![edge.id]))
            .collect();
    }
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    }
}

#[test]
fn back_target_reaching_source_only_through_restart_is_invalid() {
    let mut restart = edge(1, 1, 2, false);
    restart.restart = true;
    let edges = vec![
        edge(0, 0, 1, false),
        restart,
        edge(2, 2, 1, true),
        edge(3, 4, 5, false),
        edge(4, 5, 4, true),
    ];

    let result = check(graph(6, edges));
    assert!(
        result
            .as_ref()
            .err()
            .is_some_and(|issues| issues.iter().any(|issue| issue.code == "InvalidEdge")),
        "{result:?}"
    );
}

#[test]
fn back_target_reaching_source_only_through_second_back_is_invalid() {
    let edges = vec![
        edge(0, 0, 1, false),
        edge(1, 1, 3, false),
        edge(2, 3, 2, true),
        edge(3, 2, 1, true),
        edge(4, 4, 5, false),
        edge(5, 5, 4, true),
    ];

    let result = check(graph(6, edges));
    assert!(
        result
            .as_ref()
            .err()
            .is_some_and(|issues| issues.iter().any(|issue| issue.code == "InvalidEdge")),
        "{result:?}"
    );
}

#[test]
fn valid_forward_return_with_parallel_exit_accepts_back_edge() {
    let mut edges = vec![
        edge(0, 0, 1, false),
        edge(1, 1, 2, false),
        edge(2, 2, 1, true),
        edge(3, 2, 3, false),
        edge(4, 4, 5, false),
        edge(5, 5, 4, true),
    ];
    edges[2].when = Some("true".to_owned());
    let mut graph = graph(6, edges);
    graph.nodes[2].groups = vec![Group::first(vec![EdgeId::new(2), EdgeId::new(3)])];

    let result = check(graph);
    assert!(result.is_ok(), "{result:?}");
}
