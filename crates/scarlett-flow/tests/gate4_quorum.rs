use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};

fn node(name: &str) -> Node {
    Node::new(name)
}

fn route_graph(join: Join, groups: Vec<Group>) -> Graph {
    let mut source = node("source");
    source.groups = groups;
    let mut target = node("target");
    target.join = join;
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, target],
        edges: Vec::new(),
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

fn edge(id: u32) -> Edge {
    let mut edge = Edge::new(EdgeId::new(id), NodeId::new(0), NodeId::new(1));
    edge.when = Some(format!("params.arm_{id}"));
    edge
}

fn with_edges(mut graph: Graph, count: u32) -> Graph {
    graph.edges = (0..count).map(edge).collect();
    graph
}

fn edge_to(id: u32, from: u32, to: u32) -> Edge {
    let mut edge = Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to));
    edge.when = Some(format!("params.arm_{id}"));
    edge
}

fn graph_with_nodes(nodes: Vec<Node>, edges: Vec<Edge>, finish: u32) -> Graph {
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

#[test]
fn any_provenance_preserves_choice_exclusivity_through_downstream_all() -> Result<(), &'static str>
{
    let mut source = node("source");
    source.groups = vec![Group::first(vec![
        EdgeId::new(0),
        EdgeId::new(1),
        EdgeId::new(2),
    ])];
    let mut any = node("any");
    any.join = Join::Any;
    any.groups = vec![Group::first(vec![EdgeId::new(3)])];
    let all = node("all");
    let graph = graph_with_nodes(
        vec![source, any, all],
        vec![
            edge_to(0, 0, 1),
            edge_to(1, 0, 1),
            edge_to(2, 0, 2),
            edge_to(3, 1, 2),
        ],
        2,
    );

    let errors = match check(graph) {
        Ok(_) => return Err("the downstream all join cannot receive any choice and C"),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "ImpossibleJoin"));
    Ok(())
}

#[test]
fn quorum_upper_bound_allows_four_routes_from_the_other_arms() {
    let mut source = node("source");
    source.groups = vec![
        Group::first(vec![EdgeId::new(0), EdgeId::new(1)]),
        Group::first(vec![EdgeId::new(2), EdgeId::new(3)]),
    ];
    let mut a = node("a");
    a.groups = vec![
        Group::first(vec![EdgeId::new(4)]),
        Group::first(vec![EdgeId::new(5)]),
        Group::first(vec![EdgeId::new(6)]),
    ];
    let mut b = node("b");
    b.groups = vec![
        Group::first(vec![EdgeId::new(7)]),
        Group::first(vec![EdgeId::new(8)]),
    ];
    let mut c = node("c");
    c.groups = vec![Group::first(vec![EdgeId::new(9)])];
    let mut d = node("d");
    d.groups = vec![Group::first(vec![EdgeId::new(10)])];
    let mut join = node("join");
    join.join = Join::Quorum(4);
    let graph = graph_with_nodes(
        vec![source, a, b, c, d, join],
        vec![
            edge_to(0, 0, 1),
            edge_to(1, 0, 2),
            edge_to(2, 0, 3),
            edge_to(3, 0, 4),
            edge_to(4, 1, 5),
            edge_to(5, 1, 5),
            edge_to(6, 1, 5),
            edge_to(7, 2, 5),
            edge_to(8, 2, 5),
            edge_to(9, 3, 5),
            edge_to(10, 4, 5),
        ],
        5,
    );

    assert!(check(graph).is_ok());
}

#[test]
fn quorum_zero_is_rejected() -> Result<(), &'static str> {
    let graph = with_edges(
        route_graph(Join::Quorum(0), vec![Group::first(vec![EdgeId::new(0)])]),
        1,
    );

    let errors = match check(graph) {
        Ok(_) => return Err("zero quorum cannot admit a graph"),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "InvalidQuorum"));
    Ok(())
}

#[test]
fn quorum_above_reachable_route_count_is_rejected() -> Result<(), &'static str> {
    let graph = with_edges(
        route_graph(
            Join::Quorum(2),
            vec![Group::first(vec![
                EdgeId::new(0),
                EdgeId::new(1),
                EdgeId::new(2),
            ])],
        ),
        3,
    );

    let errors = match check(graph) {
        Ok(_) => return Err("one exclusive route group can reach only one edge"),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "ImpossibleJoin"));
    Ok(())
}

#[test]
fn quorum_above_all_routes_is_rejected() -> Result<(), &'static str> {
    let graph = with_edges(
        route_graph(
            Join::Quorum(4),
            vec![Group::first(vec![
                EdgeId::new(0),
                EdgeId::new(1),
                EdgeId::new(2),
            ])],
        ),
        3,
    );

    let errors = match check(graph) {
        Ok(_) => return Err("a quorum cannot require more routes than exist"),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "InvalidQuorum"));
    Ok(())
}

#[test]
fn all_join_rejects_mutually_exclusive_routes_at_the_boundary() -> Result<(), &'static str> {
    let graph = with_edges(
        route_graph(
            Join::All,
            vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])],
        ),
        2,
    );

    let errors = match check(graph) {
        Ok(_) => return Err("all cannot wait for two arms of one choice"),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "ImpossibleJoin"));
    Ok(())
}

#[test]
fn quorum_accepts_reachable_choices_from_several_groups() -> Result<(), &'static str> {
    let graph = with_edges(
        route_graph(
            Join::Quorum(2),
            vec![
                Group::first(vec![EdgeId::new(0), EdgeId::new(1)]),
                Group::first(vec![EdgeId::new(2), EdgeId::new(3)]),
            ],
        ),
        4,
    );

    let checked = match check(graph) {
        Ok(checked) => checked,
        Err(_) => return Err("one route from each group can satisfy quorum two"),
    };
    assert_eq!(checked.graph().nodes[1].join, Join::Quorum(2));
    Ok(())
}

#[test]
fn quorum_rejects_when_parallel_shape_has_only_one_reachable_choice() -> Result<(), &'static str> {
    let graph = with_edges(
        route_graph(
            Join::Quorum(2),
            vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])],
        ),
        2,
    );

    let errors = match check(graph) {
        Ok(_) => return Err("parallel arms in one group remain mutually exclusive"),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "ImpossibleJoin"));
    Ok(())
}

#[test]
fn quorum_three_rejects_two_independent_choices_while_quorum_two_is_valid(
) -> Result<(), &'static str> {
    let graph = |join| {
        let mut source = node("source");
        source.groups = vec![
            Group::first(vec![EdgeId::new(0), EdgeId::new(1)]),
            Group::first(vec![EdgeId::new(2), EdgeId::new(3)]),
        ];
        let mut a = node("a");
        a.groups = vec![Group::first(vec![EdgeId::new(4)])];
        let mut b = node("b");
        b.groups = vec![Group::first(vec![EdgeId::new(5)])];
        let mut c = node("c");
        c.groups = vec![Group::first(vec![EdgeId::new(6)])];
        let mut d = node("d");
        d.groups = vec![Group::first(vec![EdgeId::new(7)])];
        let mut join_node = node("join");
        join_node.join = join;
        graph_with_nodes(
            vec![source, a, b, c, d, join_node],
            vec![
                edge_to(0, 0, 1),
                edge_to(1, 0, 2),
                edge_to(2, 0, 3),
                edge_to(3, 0, 4),
                edge_to(4, 1, 5),
                edge_to(5, 2, 5),
                edge_to(6, 3, 5),
                edge_to(7, 4, 5),
            ],
            5,
        )
    };

    assert!(check(graph(Join::Quorum(2))).is_ok());
    let errors = check(graph(Join::Quorum(3)))
        .expect_err("two independent choices can forward at most two routes");
    assert!(errors
        .iter()
        .any(|issue| { issue.code == "ImpossibleJoin" || issue.code == "InvalidQuorum" }));
    Ok(())
}
