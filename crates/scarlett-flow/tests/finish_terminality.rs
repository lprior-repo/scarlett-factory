use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId};

fn node(name: &str) -> Node {
    Node::new(name)
}

fn edge(id: u32, from: u32, to: u32, back: bool) -> Edge {
    let mut edge = Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to));
    edge.back = back;
    edge
}

fn owned(mut graph: Graph) -> Graph {
    for source in 0..graph.nodes.len() {
        let edges = graph
            .edges
            .iter()
            .filter(|edge| edge.from == NodeId::new(source as u32))
            .map(|edge| edge.id)
            .collect::<Vec<_>>();
        if !edges.is_empty() {
            graph.nodes[source].groups.push(Group::first(edges));
        }
    }
    graph
}

#[test]
fn finish_with_outgoing_ordinary_edge_is_rejected() -> Result<(), &'static str> {
    let graph = owned(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node("entry"), node("finish"), node("sink")],
        edges: vec![edge(0, 0, 1, false), edge(1, 1, 2, false)],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
        ..Graph::default()
    });

    let errors = match check(graph) {
        Ok(_) => return Err("finish with an outgoing ordinary edge must be rejected"),
        Err(errors) => errors,
    };
    assert!(
        errors
            .iter()
            .any(|issue| issue.code == "FinishNotTerminal" && issue.node == Some(NodeId::new(1)))
    );
    Ok(())
}

#[test]
fn finish_as_sink_is_admitted() -> Result<(), &'static str> {
    let graph = owned(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node("entry"), node("finish")],
        edges: vec![edge(0, 0, 1, false)],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
        ..Graph::default()
    });

    let checked = check(graph).map_err(|_| "finish as a sink is admissible")?;
    assert_eq!(checked.graph().finish, Some(NodeId::new(1)));
    Ok(())
}

#[test]
fn graph_without_finish_is_admitted() -> Result<(), &'static str> {
    let graph = owned(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node("entry"), node("sink")],
        edges: vec![edge(0, 0, 1, false)],
        entries: vec![NodeId::new(0)],
        finish: None,
        ..Graph::default()
    });

    let checked = check(graph).map_err(|_| "a graph without finish is admissible")?;
    assert_eq!(checked.graph().finish, None);
    Ok(())
}
