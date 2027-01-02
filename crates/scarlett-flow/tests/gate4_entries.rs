use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};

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
fn ordinary_incoming_edge_rejects_entry_with_incoming_entry() -> Result<(), &'static str> {
    let graph = owned(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node("entry"), node("source")],
        edges: vec![edge(0, 1, 0, false)],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    });

    let errors = match check(graph) {
        Ok(_) => return Err("ordinary incoming edges must reject an entry"),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "IncomingEntry"));
    Ok(())
}

#[test]
fn back_edge_to_entry_is_admissible() -> Result<(), &'static str> {
    let mut entry = node("entry");
    entry.join = Join::Any;
    let graph = owned(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![entry, node("body")],
        edges: vec![edge(0, 0, 1, false), edge(1, 1, 0, true)],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    });

    let checked = check(graph).map_err(|_| "a marked back edge is a valid entrance")?;
    assert!(checked
        .warnings()
        .iter()
        .all(|issue| issue.code != "IncomingEntry"));
    Ok(())
}

#[test]
fn unconnected_nodes_do_not_trigger_unreachable_rejection() -> Result<(), &'static str> {
    let graph = owned(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node("entry"), node("reachable"), node("unconnected")],
        edges: vec![edge(0, 0, 1, false)],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    });

    let checked = check(graph).map_err(|_| "ordinary unconnected nodes are admissible")?;
    assert_eq!(checked.graph().nodes.len(), 3);
    Ok(())
}

#[test]
fn multiple_valid_entries_are_admissible() -> Result<(), &'static str> {
    let graph = owned(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node("first"), node("second"), node("sink")],
        edges: vec![edge(0, 0, 2, false), edge(1, 1, 2, false)],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        ..Graph::default()
    });

    let checked =
        check(graph).map_err(|_| "multiple entrances without incoming edges are valid")?;
    assert_eq!(
        checked.graph().entries,
        vec![NodeId::new(0), NodeId::new(1)]
    );
    Ok(())
}

#[test]
fn duplicate_entry_is_reported_independently_of_incoming_edge_checks() -> Result<(), &'static str> {
    let graph = owned(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node("entry"), node("sink")],
        edges: vec![edge(0, 0, 1, false)],
        entries: vec![NodeId::new(0), NodeId::new(0)],
        ..Graph::default()
    });

    let errors = match check(graph) {
        Ok(_) => return Err("the repeated entry id must be rejected"),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "DuplicateEntry"));
    assert!(errors.iter().all(|issue| issue.code != "IncomingEntry"));
    Ok(())
}

#[test]
fn entry_with_empty_edge_input_is_admissible() -> Result<(), &'static str> {
    let graph = owned(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node("entry")],
        edges: vec![],
        entries: vec![NodeId::new(0)],
        ..Graph::default()
    });

    let checked = check(graph).map_err(|_| "an entry with no edges is admissible")?;
    assert_eq!(checked.graph().entries, vec![NodeId::new(0)]);
    Ok(())
}
