use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, Graph, Group, Join, Node};
use scarlett_flow::ids::{EdgeId, NodeId};

fn node(name: &str) -> Node {
    Node::new(name)
}

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn conditional_edge(id: u32, from: u32, to: u32, condition: &str) -> Edge {
    let mut result = edge(id, from, to);
    result.when = Some(condition.to_string());
    result
}

fn graph(nodes: Vec<Node>, edges: Vec<Edge>) -> Graph {
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    }
}

fn issue_codes(graph: Graph) -> Vec<&'static str> {
    match check(graph) {
        Ok(_) => Vec::new(),
        Err(issues) => issues.into_iter().map(|issue| issue.code).collect(),
    }
}

#[test]
fn all_join_rejects_mutually_exclusive_direct_arms() {
    let mut start = node("start");
    start.groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])];
    let mut join = node("join");
    join.join = Join::All;

    let codes = issue_codes(graph(
        vec![start, join],
        vec![conditional_edge(0, 0, 1, "input.left"), edge(1, 0, 1)],
    ));

    assert!(codes.contains(&"ImpossibleJoin"));
}

#[test]
fn any_join_can_merge_exclusive_arms_before_an_independent_all_join() {
    let mut start = node("start");
    start.groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])];
    let mut left = node("left");
    left.groups = vec![
        Group::first(vec![EdgeId::new(2)]),
        Group::first(vec![EdgeId::new(3)]),
    ];
    let mut right = node("right");
    right.groups = vec![Group::first(vec![EdgeId::new(4)])];
    let mut merge = node("merge");
    merge.join = Join::Any;
    merge.groups = vec![Group::first(vec![EdgeId::new(5)])];
    let mut join = node("join");
    join.join = Join::All;

    let workflow = graph(
        vec![start, left, right, merge, join],
        vec![
            conditional_edge(0, 0, 1, "input.left"),
            edge(1, 0, 2),
            edge(2, 1, 3),
            edge(3, 1, 4),
            edge(4, 2, 3),
            edge(5, 3, 4),
        ],
    );

    let result = check(workflow);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn all_join_rejects_exclusive_routes_hidden_behind_an_any_merge() {
    let mut start = node("start");
    start.groups = vec![Group::first(vec![
        EdgeId::new(0),
        EdgeId::new(1),
        EdgeId::new(2),
    ])];
    let mut left = node("left");
    left.groups = vec![Group::first(vec![EdgeId::new(3)])];
    let mut middle = node("middle");
    middle.groups = vec![Group::first(vec![EdgeId::new(4)])];
    let mut right = node("right");
    right.groups = vec![Group::first(vec![EdgeId::new(5)])];
    let mut merge = node("merge");
    merge.join = Join::Any;
    merge.groups = vec![Group::first(vec![EdgeId::new(6)])];
    let mut join = node("join");
    join.join = Join::All;

    let codes = issue_codes(graph(
        vec![start, left, middle, right, merge, join],
        vec![
            conditional_edge(0, 0, 1, "input.left"),
            conditional_edge(1, 0, 2, "input.middle"),
            edge(2, 0, 3),
            edge(3, 1, 4),
            edge(4, 2, 4),
            edge(5, 3, 5),
            edge(6, 4, 5),
        ],
    ));

    assert!(codes.contains(&"ImpossibleJoin"), "{codes:?}");
}

#[test]
fn all_join_accepts_viable_independent_parallel_paths() {
    let mut left = node("left");
    left.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut right = node("right");
    right.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut join = node("join");
    join.join = Join::All;

    let mut workflow = graph(vec![left, right, join], vec![edge(0, 0, 2), edge(1, 1, 2)]);
    workflow.entries = vec![NodeId::new(0), NodeId::new(1)];

    assert!(check(workflow).is_ok());
}

#[test]
fn quorum_accepts_choice_fallback_and_independent_path_after_any_merge() {
    let mut start = node("start");
    start.groups = vec![
        Group::first(vec![EdgeId::new(0), EdgeId::new(1)]),
        Group::first(vec![EdgeId::new(2)]),
    ];
    let mut merge = node("merge");
    merge.join = Join::Any;
    merge.groups = vec![Group::first(vec![EdgeId::new(3)])];
    let mut target = node("target");
    target.join = Join::Quorum(2);

    let workflow = graph(
        vec![start, merge, target],
        vec![
            conditional_edge(0, 0, 1, "input.take_merge"),
            edge(1, 0, 2),
            edge(2, 0, 1),
            edge(3, 1, 2),
        ],
    );

    assert!(check(workflow).is_ok());
}

#[test]
fn any_join_accepts_a_convergence_of_mutually_exclusive_arms() {
    let mut start = node("start");
    start.groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])];
    let mut left = node("left");
    left.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut right = node("right");
    right.groups = vec![Group::first(vec![EdgeId::new(3)])];
    let mut join = node("join");
    join.join = Join::Any;

    let workflow = graph(
        vec![start, left, right, join],
        vec![
            conditional_edge(0, 0, 1, "input.left"),
            edge(1, 0, 2),
            edge(2, 1, 3),
            edge(3, 2, 3),
        ],
    );

    assert!(check(workflow).is_ok());
}
