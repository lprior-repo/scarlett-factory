use std::panic::{catch_unwind, AssertUnwindSafe};

use scarlett_flow::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId};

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

fn rejected_with_code(graph: Graph, code: &'static str) -> Result<(), &'static str> {
    let result = catch_unwind(AssertUnwindSafe(|| check(graph)))
        .map_err(|_| "graph checking must reject without panicking")?;
    let errors = result.err().ok_or("invalid graph must be rejected")?;
    assert!(errors.iter().any(|issue| issue.code == code));
    Ok(())
}

#[test]
fn duplicate_edge_dense_id_is_typed_rejection() -> Result<(), &'static str> {
    let mut graph = valid_graph();
    graph
        .edges
        .push(Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)));
    rejected_with_code(graph, "DuplicateEdge")
}

#[test]
fn edge_source_out_of_range_is_typed_rejection() -> Result<(), &'static str> {
    let mut graph = valid_graph();
    graph.edges[0].from = NodeId::new(9);
    rejected_with_code(graph, "UnknownNode")
}

#[test]
fn edge_target_out_of_range_is_typed_rejection() -> Result<(), &'static str> {
    let mut graph = valid_graph();
    graph.edges[0].to = NodeId::new(9);
    rejected_with_code(graph, "UnknownNode")
}

#[test]
fn terminal_target_out_of_range_is_typed_rejection() -> Result<(), &'static str> {
    let mut graph = valid_graph();
    graph.finish = Some(NodeId::new(9));
    rejected_with_code(graph, "UnknownNode")
}

#[test]
fn entry_target_out_of_range_is_typed_rejection() -> Result<(), &'static str> {
    let mut graph = valid_graph();
    graph.entries = vec![NodeId::new(9)];
    rejected_with_code(graph, "UnknownNode")
}

#[test]
fn condition_reference_to_missing_edge_is_typed_rejection() -> Result<(), &'static str> {
    let mut graph = valid_graph();
    graph.nodes[0].groups = vec![Group::first(vec![EdgeId::new(9)])];
    rejected_with_code(graph, "UnknownEdge")
}

#[test]
fn duplicate_entry_is_typed_rejection() -> Result<(), &'static str> {
    let mut graph = valid_graph();
    graph.entries = vec![NodeId::new(0), NodeId::new(0)];
    rejected_with_code(graph, "DuplicateEntry")
}

#[test]
fn missing_entry_is_typed_rejection() -> Result<(), &'static str> {
    let mut graph = valid_graph();
    graph.entries.clear();
    rejected_with_code(graph, "MissingEntry")
}
