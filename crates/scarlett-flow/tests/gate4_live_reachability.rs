use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Growth, LiveGraph, Node, NodeId, Scope};

fn linear_graph() -> Graph {
    let mut source = Node::new("source");
    source.groups.push(Group::first(vec![EdgeId::new(0)]));
    let target = Node::new("target");
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, target],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Scope {
            name: "root".to_string(),
            parent: None,
        }],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

fn checked_live(graph: Graph) -> LiveGraph {
    check(graph)
        .map(LiveGraph::new)
        .unwrap_or_else(|issues| panic!("valid fixture rejected: {issues:?}"))
}

#[test]
fn withdrawing_edge_removes_it_from_live_reachability() {
    let mut live = checked_live(linear_graph());

    live.grow(Growth {
        withdraw_edges: vec![EdgeId::new(0)],
        ..Growth::default()
    })
    .unwrap_or_else(|issues| panic!("withdrawal rejected: {issues:?}"));

    assert!(!live.edge_active(EdgeId::new(0)));
    assert!(live.incoming(NodeId::new(1)).next().is_none());
}

#[test]
fn withdrawn_edge_reference_cannot_be_reactivated_by_a_later_growth() {
    let mut live = checked_live(linear_graph());
    live.grow(Growth {
        withdraw_edges: vec![EdgeId::new(0)],
        ..Growth::default()
    })
    .unwrap_or_else(|issues| panic!("withdrawal rejected: {issues:?}"));

    let mut replacement = Node::new("replacement");
    replacement.groups.push(Group::first(vec![EdgeId::new(0)]));
    let result = live.grow(Growth {
        nodes: vec![replacement],
        ..Growth::default()
    });

    assert!(result.is_err());
    assert!(!live.edge_active(EdgeId::new(0)));
    assert_eq!(live.graph().nodes.len(), 2);
}

#[test]
fn validated_append_adds_a_group_without_replacing_existing_source_groups() {
    let mut live = checked_live(linear_graph());
    let appended = Node::new("appended");

    live.grow(Growth {
        nodes: vec![appended],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2))],
        ..Growth::default()
    })
    .unwrap_or_else(|issues| panic!("append rejected: {issues:?}"));

    let source = &live.graph().nodes[0];
    assert_eq!(source.groups.len(), 2);
    assert_eq!(source.groups[0].tiers[0].edges, vec![EdgeId::new(0)]);
    assert_eq!(source.groups[1].tiers[0].edges, vec![EdgeId::new(1)]);
    assert!(live.edge_active(EdgeId::new(0)));
    assert!(live.edge_active(EdgeId::new(1)));
}

#[test]
fn invalid_new_cycle_is_rejected_atomically() {
    let mut live = checked_live(linear_graph());
    let mut cycle_target = Node::new("cycle-target");
    cycle_target.groups.push(Group::first(vec![EdgeId::new(2)]));

    let result = live.grow(Growth {
        nodes: vec![cycle_target],
        edges: vec![
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(1)),
        ],
        ..Growth::default()
    });

    assert!(result.is_err());
    assert_eq!(live.graph().nodes.len(), 2);
    assert_eq!(live.graph().edges.len(), 1);
    assert!(!live.active(NodeId::new(2)));
}
