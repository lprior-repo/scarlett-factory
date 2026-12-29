use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Growth, LiveGraph, Node, NodeId};

fn live_graph() -> LiveGraph {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let graph = Graph {
        nodes: vec![source, Node::new("sink")],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
        ..Graph::default()
    };
    LiveGraph::new(check(graph).expect("fixture is valid"))
}

fn assert_unchanged(
    live: &LiveGraph,
    graph: &Graph,
    counters: (u32, u32, u32),
    active: [bool; 2],
    edges: [bool; 1],
) {
    assert_eq!(live.graph(), graph);
    assert_eq!(live.counters(), counters);
    assert_eq!(
        [live.active(NodeId::new(0)), live.active(NodeId::new(1))],
        active
    );
    assert_eq!(live.edge_active(EdgeId::new(0)), edges[0]);
}

#[test]
fn old_or_future_edge_id_is_rejected_atomically() {
    for id in [EdgeId::new(0), EdgeId::new(9)] {
        let mut live = live_graph();
        let before = live.graph().clone();
        let counters = live.counters();
        let result = live.grow(Growth {
            nodes: vec![Node::new("new")],
            edges: vec![Edge::new(id, NodeId::new(0), NodeId::new(2))],
            ..Growth::default()
        });
        assert!(result.is_err());
        assert_unchanged(&live, &before, counters, [true, true], [true]);
    }
}

#[test]
fn withdrawn_endpoint_in_same_patch_is_rejected_atomically() {
    let mut live = live_graph();
    let before = live.graph().clone();
    let counters = live.counters();
    let result = live.grow(Growth {
        withdraw_nodes: vec![NodeId::new(1)],
        nodes: vec![Node::new("new")],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1))],
        ..Growth::default()
    });
    assert!(result.is_err());
    assert_unchanged(&live, &before, counters, [true, true], [true]);
}

#[test]
fn withdrawn_endpoint_from_prior_patch_is_rejected_atomically() {
    let mut live = live_graph();
    live.grow(Growth {
        withdraw_nodes: vec![NodeId::new(1)],
        ..Growth::default()
    })
    .expect("withdrawal is valid");
    let before = live.graph().clone();
    let counters = live.counters();
    let result = live.grow(Growth {
        nodes: vec![Node::new("new")],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1))],
        ..Growth::default()
    });
    assert!(result.is_err());
    assert_eq!(live.graph(), &before);
    assert_eq!(live.counters(), counters);
    assert!(!live.active(NodeId::new(1)));
    assert!(live.active(NodeId::new(0)));
    assert!(!live.edge_active(EdgeId::new(0)));
}

#[test]
fn exact_next_edge_id_succeeds() {
    let mut live = live_graph();
    live.grow(Growth {
        nodes: vec![Node::new("new")],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2))],
        ..Growth::default()
    })
    .expect("next edge id is accepted");
    assert_eq!(live.counters(), (3, 2, 1));
    assert!(live.active(NodeId::new(2)));
    assert!(live.edge_active(EdgeId::new(1)));
}
