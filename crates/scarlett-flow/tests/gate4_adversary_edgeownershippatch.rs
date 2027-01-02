use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Growth, LiveGraph, Node, NodeId};

fn checked_live() -> Result<LiveGraph, String> {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut middle = Node::new("middle");
    middle.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, middle, Node::new("target")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
        ],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
        ..Graph::default()
    };
    Ok(LiveGraph::new(
        check(graph).map_err(|error| format!("{error:?}"))?,
    ))
}

#[test]
fn new_node_with_unknown_group_edge_is_rejected_without_projection_stripping_it(
) -> Result<(), String> {
    let mut live = checked_live()?;
    let before = live.counters();
    let mut invalid = Node::new("unknown-edge");
    invalid.groups = vec![Group::first(vec![EdgeId::new(99)])];

    assert!(live
        .grow(Growth {
            nodes: vec![invalid],
            ..Growth::default()
        })
        .is_err());
    assert_eq!(live.counters(), before);
    assert_eq!(live.graph().nodes.len(), 3);
    assert!(live.active(NodeId::new(2)));
    Ok(())
}

#[test]
fn new_node_cannot_reference_an_edge_withdrawn_by_an_earlier_growth() -> Result<(), String> {
    let mut live = checked_live()?;
    live.grow(Growth {
        withdraw_edges: vec![EdgeId::new(1)],
        ..Growth::default()
    })
    .map_err(|error| format!("{error:?}"))?;
    let before = live.counters();
    let mut invalid = Node::new("withdrawn-edge");
    invalid.groups = vec![Group::first(vec![EdgeId::new(1)])];

    assert!(live
        .grow(Growth {
            nodes: vec![invalid],
            ..Growth::default()
        })
        .is_err());
    assert_eq!(live.counters(), before);
    assert_eq!(live.graph().nodes.len(), 3);
    assert!(!live.edge_active(EdgeId::new(1)));
    Ok(())
}

#[test]
fn existing_group_may_be_stripped_when_its_edge_is_later_withdrawn() -> Result<(), String> {
    let mut live = checked_live()?;

    live.grow(Growth {
        withdraw_edges: vec![EdgeId::new(1)],
        ..Growth::default()
    })
    .map_err(|error| format!("{error:?}"))?;

    assert!(!live.edge_active(EdgeId::new(1)));
    assert!(live.graph().nodes[1].groups.is_empty());
    Ok(())
}
