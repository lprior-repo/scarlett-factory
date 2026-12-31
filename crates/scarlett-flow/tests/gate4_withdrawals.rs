use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Growth, Join, LiveGraph, Node, NodeId};

fn pending_graph() -> Graph {
    let mut graph = Graph::default();
    graph.nodes = vec![
        Node::new("source"),
        Node::new("middle"),
        Node::new("peer"),
        Node::new("join"),
    ];
    graph.nodes[0].groups = vec![Group::first(vec![EdgeId::new(0)])];
    graph.nodes[1].groups = vec![Group::first(vec![EdgeId::new(1)])];
    graph.nodes[2].groups = vec![Group::first(vec![EdgeId::new(2)])];
    graph.nodes[3].join = Join::All;
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(3)),
        Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(3)),
    ];
    graph.entries = vec![NodeId::new(0), NodeId::new(2)];
    graph.finish = Some(NodeId::new(3));
    graph
}

fn live_pending_graph() -> Result<LiveGraph, Box<dyn std::error::Error>> {
    Ok(LiveGraph::new(check(pending_graph()).map_err(
        |issues| format!("pending graph rejected: {issues:?}"),
    )?))
}

#[test]
fn withdrawal_preserves_original_ids_when_growth_adds_the_next_node(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("withdrawn"), Node::new("survivor")];
    graph.nodes[1].groups = vec![Group::first(vec![EdgeId::new(0)])];
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(1), NodeId::new(0))];
    graph.entries = vec![NodeId::new(1)];
    graph.finish = Some(NodeId::new(1));
    let mut live =
        LiveGraph::new(check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?);

    live.grow(Growth {
        withdraw_nodes: vec![NodeId::new(0)],
        nodes: vec![Node::new("new")],
        edges: vec![Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2))],
        ..Growth::default()
    })
    .map_err(|issues| format!("growth rejected: {issues:?}"))?;

    assert!(!live.active(NodeId::new(0)));
    assert!(live.active(NodeId::new(1)));
    assert!(live.active(NodeId::new(2)));
    let incoming: Vec<_> = live.incoming(NodeId::new(2)).map(|edge| edge.id).collect();
    assert_eq!(incoming, vec![EdgeId::new(1)]);
    Ok(())
}

#[test]
fn invalid_growth_after_withdrawal_is_atomic() -> Result<(), Box<dyn std::error::Error>> {
    let mut live = live_pending_graph()?;
    let before = live.counters();
    let mut invalid = Node::new("invalid");
    invalid.condition = Some("(".to_owned());

    let result = live.grow(Growth {
        withdraw_nodes: vec![NodeId::new(1)],
        nodes: vec![invalid],
        ..Growth::default()
    });

    assert!(result.is_err());
    assert_eq!(live.counters(), before);
    assert!(live.active(NodeId::new(1)));
    assert!(live.edge_active(EdgeId::new(1)));
    Ok(())
}

#[test]
fn withdrawing_middle_node_removes_incident_edges_from_active_join(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut live = live_pending_graph()?;

    live.grow(Growth {
        withdraw_nodes: vec![NodeId::new(1)],
        ..Growth::default()
    })
    .map_err(|issues| format!("growth rejected: {issues:?}"))?;

    assert!(!live.active(NodeId::new(1)));
    assert!(!live.edge_active(EdgeId::new(0)));
    assert!(!live.edge_active(EdgeId::new(1)));
    assert!(live.edge_active(EdgeId::new(2)));
    let incoming: Vec<_> = live.incoming(NodeId::new(3)).map(|edge| edge.id).collect();
    assert_eq!(incoming, vec![EdgeId::new(2)]);
    Ok(())
}

#[test]
fn withdrawals_do_not_reuse_ids_or_names_and_later_growth_keeps_counters(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut live = live_pending_graph()?;
    live.grow(Growth {
        withdraw_nodes: vec![NodeId::new(1)],
        ..Growth::default()
    })
    .map_err(|issues| format!("growth rejected: {issues:?}"))?;
    assert_eq!(live.counters(), (4, 3, 1));

    let duplicate_name = Growth {
        nodes: vec![Node::new("middle")],
        ..Growth::default()
    };
    assert!(live.grow(duplicate_name).is_err());
    assert_eq!(live.counters(), (4, 3, 1));

    let added = Node::new("later");
    live.grow(Growth {
        nodes: vec![added],
        edges: vec![Edge::new(EdgeId::new(3), NodeId::new(2), NodeId::new(4))],
        ..Growth::default()
    })
    .map_err(|issues| format!("growth rejected: {issues:?}"))?;
    assert!(live.active(NodeId::new(4)));
    assert!(live.edge_active(EdgeId::new(3)));
    assert_eq!(live.counters(), (5, 4, 1));
    Ok(())
}

#[test]
fn withdrawing_a_bogus_node_id_is_rejected_without_mutation(
) -> Result<(), Box<dyn std::error::Error>> {
    let mut live = live_pending_graph()?;
    let before = live.counters();

    let result = live.grow(Growth {
        withdraw_nodes: vec![NodeId::new(99)],
        ..Growth::default()
    });

    assert!(result.is_err());
    assert_eq!(live.counters(), before);
    assert!(live.active(NodeId::new(1)));
    assert!(live.edge_active(EdgeId::new(1)));
    Ok(())
}
