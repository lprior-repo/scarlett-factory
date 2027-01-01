use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Scope};

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn graph(nodes: usize, edges: Vec<Edge>, groups: &[(usize, Vec<EdgeId>)]) -> Graph {
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: (0..nodes)
            .map(|index| Node::new(format!("n{index}")))
            .collect(),
        edges,
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new((nodes - 1) as u32)),
    };
    for &(node, ref edge_ids) in groups {
        graph.nodes[node]
            .groups
            .push(Group::first(
                edge_ids.iter().map(|edge_id| EdgeId::new(edge_id.get())).collect(),
            ));
    }
    graph
}

#[test]
fn restart_edge_is_excluded_from_cycle_detection_with_ordinary_path() {
    let mut ordinary = edge(2, 2, 3);
    ordinary.when = Some("true".to_owned());
    let mut restart = edge(3, 2, 1);
    restart.restart = true;
    let graph = graph(
        4,
        vec![edge(0, 0, 1), edge(1, 1, 2), ordinary, restart],
        &[
            (0, vec![EdgeId::new(0)]),
            (1, vec![EdgeId::new(1)]),
            (2, vec![EdgeId::new(2), EdgeId::new(3)]),
        ],
    );

    let result = check(graph);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn restart_edge_in_second_group_is_rejected() {
    let mut ordinary = edge(1, 1, 2);
    ordinary.when = Some("true".to_owned());
    let mut restart = edge(2, 1, 3);
    restart.restart = true;
    let graph = graph(
        4,
        vec![edge(0, 0, 1), ordinary, restart],
        &[
            (0, vec![EdgeId::new(0)]),
            (1, vec![EdgeId::new(1)]),
            (1, vec![EdgeId::new(2)]),
        ],
    );

    let issues = check(graph).err().unwrap_or_default();
    assert!(
        issues.iter().any(|issue| issue.code == "RestartGroups"),
        "{issues:?}"
    );
}
