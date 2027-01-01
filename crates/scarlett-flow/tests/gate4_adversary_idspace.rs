use scarlett_flow::check;
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Node, NodeId, Scope};

fn valid_graph() -> Graph {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, Node::new("finish")],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
        ..Graph::default()
    }
}

fn has_code(graph: Graph, code: &'static str) -> bool {
    check(graph).is_err_and(|issues| issues.iter().any(|issue| issue.code == code))
}

#[test]
fn max_node_ids_in_positional_roles_are_rejected() {
    let mut graph = valid_graph();
    graph.entries = vec![NodeId::new(u32::MAX)];
    assert!(has_code(graph, "UnknownNode"));

    let mut graph = valid_graph();
    graph.finish = Some(NodeId::new(u32::MAX));
    assert!(has_code(graph, "UnknownNode"));

    let mut graph = valid_graph();
    graph.edges[0].from = NodeId::new(u32::MAX);
    assert!(has_code(graph, "UnknownNode"));

    let mut graph = valid_graph();
    graph.edges[0].to = NodeId::new(u32::MAX);
    assert!(has_code(graph, "UnknownNode"));

    let mut graph = valid_graph();
    graph.nodes[0].scope = scarlett_flow::graph::ScopeId::new(u32::MAX);
    assert!(has_code(graph, "UnknownScope"));

    let mut graph = valid_graph();
    graph.nodes[0].fanout = Some(Fanout {
        items: "input.items".to_owned(),
        until: Some(NodeId::new(u32::MAX)),
        ..Fanout::default()
    });
    assert!(has_code(graph, "UnknownNode"));
}

#[test]
fn max_edge_ids_in_positional_roles_are_rejected() {
    let mut graph = valid_graph();
    graph.edges[0].id = EdgeId::new(u32::MAX);
    assert!(has_code(graph, "InvalidEdge"));

    let mut graph = valid_graph();
    graph.nodes[0].groups = vec![Group::first(vec![EdgeId::new(u32::MAX)])];
    assert!(has_code(graph, "UnknownEdge"));
}

#[test]
fn max_scope_parent_id_is_rejected() {
    let mut graph = valid_graph();
    graph.scopes.push(Scope {
        name: "child".to_owned(),
        parent: Some(scarlett_flow::graph::ScopeId::new(u32::MAX)),
    });
    assert!(has_code(graph, "UnknownScope"));
}
