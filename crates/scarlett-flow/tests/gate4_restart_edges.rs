use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::EdgeId;

fn graph(nodes: usize, edges: Vec<Edge>, groups: &[(usize, Vec<EdgeId>)]) -> Graph {
    let mut result = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: (0..nodes)
            .map(|index| {
                let mut node = Node::new(format!("n{index}"));
                node.max_firings = 3;
                node
            })
            .collect(),
        edges,
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new((nodes - 1) as u32)),
    };
    for &(node, ref edge_ids) in groups {
        result.nodes[node].groups = vec![Group::first(edge_ids.iter().copied().collect())];
    }
    result
}

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn codes(graph: Graph) -> Vec<&'static str> {
    check(graph)
        .err()
        .unwrap_or_default()
        .into_iter()
        .map(|issue| issue.code)
        .collect()
}

#[test]
fn restart_arm_is_not_an_ordinary_back_edge() {
    let mut restart = edge(1, 1, 1);
    restart.restart = true;
    let mut graph = graph(
        2,
        vec![edge(0, 0, 1), restart],
        &[(0, vec![EdgeId::new(0)]), (1, vec![EdgeId::new(1)])],
    );
    graph.nodes[1].join = Join::Any;
    assert!(!codes(graph).contains(&"UnmarkedCycle"));
}

#[test]
fn ordinary_back_edge_requires_back_marker_and_loop_target_join() {
    let mut back = edge(1, 1, 1);
    back.back = true;
    let mut graph = graph(
        2,
        vec![edge(0, 0, 1), back],
        &[(0, vec![EdgeId::new(0)]), (1, vec![EdgeId::new(1)])],
    );
    graph.nodes[1].join = Join::Any;
    let issues = codes(graph);
    assert!(!issues.contains(&"UnmarkedCycle"));
    assert!(!issues.contains(&"LoopJoin"));
}

#[test]
fn restart_and_normal_arms_can_share_one_group_as_alternatives() {
    let mut restart = edge(1, 1, 2);
    restart.restart = true;
    let normal = edge(2, 1, 3);
    let graph = graph(
        4,
        vec![edge(0, 0, 1), restart, normal],
        &[
            (0, vec![EdgeId::new(0)]),
            (1, vec![EdgeId::new(1), EdgeId::new(2)]),
        ],
    );
    assert!(!codes(graph).contains(&"RestartGroups"));
}

#[test]
fn restart_edge_is_rejected_when_source_has_multiple_groups() {
    let mut restart = edge(1, 1, 2);
    restart.restart = true;
    let normal = edge(2, 1, 3);
    let mut graph = graph(
        4,
        vec![edge(0, 0, 1), restart, normal],
        &[(0, vec![EdgeId::new(0)]), (1, vec![EdgeId::new(1)])],
    );
    graph.nodes[1]
        .groups
        .push(Group::first(vec![EdgeId::new(2)]));
    assert!(codes(graph).contains(&"RestartGroups"));
}

#[test]
fn restart_target_may_have_normal_incoming_without_becoming_a_loop() {
    let mut restart = edge(2, 2, 1);
    restart.restart = true;
    let mut normal = edge(0, 0, 1);
    normal.when = Some("input.items".to_owned());
    let graph = graph(
        4,
        vec![normal, edge(1, 0, 2), restart],
        &[
            (0, vec![EdgeId::new(0), EdgeId::new(1)]),
            (2, vec![EdgeId::new(2)]),
        ],
    );
    let issues = codes(graph);
    assert!(!issues.contains(&"UnmarkedCycle"));
    assert!(!issues.contains(&"InvalidEdge"));
}

#[test]
fn restart_and_back_flags_are_not_silently_interpreted_as_the_same_edge() {
    let mut marked = edge(1, 1, 1);
    marked.restart = true;
    marked.back = true;
    let graph = graph(
        2,
        vec![edge(0, 0, 1), marked],
        &[(0, vec![EdgeId::new(0)]), (1, vec![EdgeId::new(1)])],
    );
    assert!(codes(graph).contains(&"InvalidEdge"));
}
