use scarlett_flow::check::check;
use scarlett_flow::graph::{
    Edge, EdgeId, Fanout, Graph, Group, Growth, LiveGraph, Node, NodeId, Scope,
};

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn graph() -> Graph {
    let mut nodes = vec![
        Node::new("outer"),
        Node::new("body"),
        Node::new("f"),
        Node::new("b"),
        Node::new("outer_exit"),
        Node::new("finish"),
    ];
    nodes[0].fanout = Some(Fanout {
        items: "input.items".to_owned(),
        until: Some(NodeId::new(4)),
        max_parallel: 2,
        fail_fast: false,
    });
    nodes[2].fanout = Some(Fanout {
        items: "input.nested".to_owned(),
        until: Some(NodeId::new(3)),
        max_parallel: 1,
        fail_fast: false,
    });
    nodes[0].groups = vec![Group::first(vec![EdgeId::new(0)])];
    nodes[1].groups = vec![Group::first(vec![EdgeId::new(1)])];
    nodes[2].groups = vec![Group::first(vec![EdgeId::new(2)])];
    nodes[3].groups = vec![Group::first(vec![EdgeId::new(3)])];
    nodes[4].groups = vec![Group::first(vec![EdgeId::new(4)])];
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges: vec![
            edge(0, 0, 1),
            edge(1, 1, 2),
            edge(2, 2, 3),
            edge(3, 3, 4),
            edge(4, 4, 5),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(5)),
    }
}

fn live() -> LiveGraph {
    let checked = check(graph());
    assert!(
        checked.is_ok(),
        "initial graph admission failed: {:?}",
        checked.as_ref().err()
    );
    match checked {
        Ok(checked) => LiveGraph::new(checked),
        Err(_) => unreachable!(),
    }
}

fn replacement_growth() -> Growth {
    Growth {
        nodes: vec![Node::new("replacement_a"), Node::new("replacement_b")],
        edges: vec![edge(5, 1, 6), edge(6, 6, 7), edge(7, 7, 4)],
        withdraw_nodes: vec![NodeId::new(2), NodeId::new(3)],
        ..Growth::default()
    }
}

#[test]
fn live_growth_withdraws_nested_region_and_keeps_outer_exit_reachable() {
    let mut live = live();
    assert!(live.grow(replacement_growth()).is_ok());

    assert!(live.active(NodeId::new(0)));
    assert!(live.active(NodeId::new(1)));
    assert!(!live.active(NodeId::new(2)));
    assert!(!live.active(NodeId::new(3)));
    assert!(live.active(NodeId::new(4)));
    assert!(live.active(NodeId::new(5)));
    assert!(live.active(NodeId::new(6)));
    assert!(live.active(NodeId::new(7)));
    assert_eq!(live.graph().entries, vec![NodeId::new(0)]);
    assert_eq!(live.counters(), (8, 8, 1));
    assert_eq!(live.incoming(NodeId::new(4)).count(), 1);
    assert!(live.edge_active(EdgeId::new(7)));
}

#[test]
fn active_fanout_cannot_lose_until_atomically() {
    let mut live = live();
    let before: Graph = serde_json::from_str(
        &serde_json::to_string(live.graph()).expect("graph serialization"),
    )
    .expect("graph deserialization");
    let counters = live.counters();
    let result = live.grow(Growth {
        withdraw_nodes: vec![NodeId::new(3)],
        ..Growth::default()
    });

    assert!(result.is_err());
    assert_eq!(live.graph(), &before);
    assert_eq!(live.counters(), counters);
    assert!(live.active(NodeId::new(2)));
    assert!(live.active(NodeId::new(3)));
    assert_eq!(live.graph().entries, vec![NodeId::new(0)]);
}

#[test]
fn retired_region_ids_remain_tombstones_without_root_reset() {
    let mut live = live();
    assert!(live.grow(replacement_growth()).is_ok());

    assert!(!live.active(NodeId::new(2)));
    assert!(!live.active(NodeId::new(3)));
    assert_eq!(live.graph().nodes[2].name, "f");
    assert_eq!(live.graph().nodes[3].name, "b");
    assert_eq!(live.graph().entries, vec![NodeId::new(0)]);
    assert!(live.active(live.graph().entries[0]));
}
