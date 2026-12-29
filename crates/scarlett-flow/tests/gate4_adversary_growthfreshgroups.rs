use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Growth, LiveGraph, Node, NodeId, Tier};

fn live_base() -> LiveGraph {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let graph = Graph {
        nodes: vec![source, Node::new("finish")],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
        ..Graph::default()
    };
    LiveGraph::new(check(graph).expect("base graph is valid"))
}

fn rejected_then_corrected(group: Group) {
    let mut live = live_base();
    let before = live.counters();
    let mut malformed = Node::new("new");
    malformed.groups = vec![group];
    let result = live.grow(Growth {
        nodes: vec![malformed],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2))],
        ..Growth::default()
    });

    assert!(
        result
            .unwrap_err()
            .iter()
            .any(|issue| issue.code == "EmptyGroup")
    );
    assert_eq!(live.counters(), before);
    assert!(live.active(NodeId::new(0)));
    assert!(live.active(NodeId::new(1)));

    live.grow(Growth {
        nodes: vec![Node::new("new")],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2))],
        ..Growth::default()
    })
    .expect("corrected retry is admitted");
    assert!(live.active(NodeId::new(2)));
}

#[test]
fn new_node_empty_group_is_rejected_before_publication() {
    rejected_then_corrected(Group {
        tiers: Vec::new(),
        fallthrough_error: false,
    });
}

#[test]
fn new_node_empty_tier_is_rejected_before_publication() {
    rejected_then_corrected(Group {
        tiers: vec![Tier::default()],
        fallthrough_error: false,
    });
}

#[test]
fn withdrawn_edge_may_leave_existing_group_empty_and_retry_remains_usable() {
    let mut live = live_base();
    live.grow(Growth {
        withdraw_edges: vec![EdgeId::new(0)],
        ..Growth::default()
    })
    .expect("withdrawal leaves a valid empty routing result");
    assert!(live.active(NodeId::new(0)));
    assert!(!live.edge_active(EdgeId::new(0)));

    live.grow(Growth {
        nodes: vec![Node::new("new")],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2))],
        ..Growth::default()
    })
    .expect("valid retry restores routing");
    assert!(live.edge_active(EdgeId::new(1)));
    assert!(live.active(NodeId::new(2)));
}
