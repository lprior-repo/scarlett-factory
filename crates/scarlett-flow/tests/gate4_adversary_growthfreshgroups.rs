use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Growth, LiveGraph, Node, NodeId, Tier};

fn live_base() -> Result<LiveGraph, String> {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, Node::new("finish")],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        entries: vec![NodeId::new(0)],
        finish: None,
        ..Graph::default()
    };
    let checked = check(graph).map_err(|error| format!("{error:?}"))?;
    Ok(LiveGraph::new(checked))
}

fn rejected_then_corrected(group: Group) -> Result<(), String> {
    let mut live = live_base()?;
    let before = live.counters();
    let mut malformed = Node::new("new");
    malformed.groups = vec![group];
    let result = live.grow(Growth {
        nodes: vec![malformed],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2))],
        ..Growth::default()
    });

    let errors = match result {
        Ok(_) => return Err("malformed growth was admitted".to_owned()),
        Err(errors) => errors,
    };
    assert!(errors.iter().any(|issue| issue.code == "EmptyGroup"));
    assert_eq!(live.counters(), before);
    assert!(live.active(NodeId::new(0)));
    assert!(live.active(NodeId::new(1)));

    live.grow(Growth {
        nodes: vec![Node::new("new")],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2))],
        ..Growth::default()
    })
    .map_err(|error| format!("{error:?}"))?;
    assert!(live.active(NodeId::new(2)));
    Ok(())
}

#[test]
fn new_node_empty_group_is_rejected_before_publication() -> Result<(), String> {
    rejected_then_corrected(Group {
        tiers: Vec::new(),
        fallthrough_error: false,
    })
}

#[test]
fn new_node_empty_tier_is_rejected_before_publication() -> Result<(), String> {
    rejected_then_corrected(Group {
        tiers: vec![Tier::default()],
        fallthrough_error: false,
    })
}

#[test]
fn withdrawn_edge_may_leave_existing_group_empty_and_retry_remains_usable() -> Result<(), String> {
    let mut live = live_base()?;
    live.grow(Growth {
        withdraw_edges: vec![EdgeId::new(0)],
        ..Growth::default()
    })
    .map_err(|error| format!("{error:?}"))?;
    assert!(live.active(NodeId::new(0)));
    assert!(!live.edge_active(EdgeId::new(0)));

    live.grow(Growth {
        nodes: vec![Node::new("new")],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2))],
        ..Growth::default()
    })
    .map_err(|error| format!("{error:?}"))?;
    assert!(live.edge_active(EdgeId::new(1)));
    assert!(live.active(NodeId::new(2)));
    Ok(())
}
