use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Growth, LiveGraph, Node, NodeId};

fn live_base() -> Result<LiveGraph, String> {
    let mut unrelated = Node::new("unrelated");
    unrelated.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![unrelated, source, Node::new("finish")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
        ],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: Some(NodeId::new(2)),
        ..Graph::default()
    };
    Ok(LiveGraph::new(
        check(graph).map_err(|_| "base graph is invalid".to_owned())?,
    ))
}

fn fanout_growth(until: u32) -> Growth {
    let mut fan = Node::new("fanout");
    fan.fanout = Some(Fanout {
        items: "input.items".into(),
        until: Some(NodeId::new(until)),
        max_parallel: 2,
        fail_fast: true,
    });
    Growth {
        nodes: vec![fan, Node::new("fanout exit")],
        edges: vec![
            Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(3)),
            Edge::new(EdgeId::new(3), NodeId::new(3), NodeId::new(4)),
        ],
        withdraw_nodes: vec![NodeId::new(0)],
        ..Growth::default()
    }
}

fn single_fanout_growth(until: u32, withdraw_nodes: Vec<NodeId>) -> Growth {
    let mut fan = Node::new("new fanout");
    fan.fanout = Some(Fanout {
        items: "input.items".into(),
        until: Some(NodeId::new(until)),
        max_parallel: 1,
        fail_fast: false,
    });
    Growth {
        nodes: vec![fan],
        edges: vec![Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(3))],
        withdraw_nodes,
        ..Growth::default()
    }
}

#[test]
fn growth_rejects_future_fanout_until_atomically() -> Result<(), String> {
    let mut live = live_base()?;
    let before_graph = live_base()?;
    let before_counters = live.counters();

    if live.grow(single_fanout_growth(4, vec![])).is_ok() {
        return Err("future fanout until must be rejected".to_owned());
    }

    assert_eq!(live.graph(), before_graph.graph());
    assert_eq!(live.counters(), before_counters);
    Ok(())
}

#[test]
fn growth_rejects_withdrawn_fanout_until_atomically() -> Result<(), String> {
    let mut live = live_base()?;
    let before_graph = live_base()?;
    let before_counters = live.counters();

    if live
        .grow(single_fanout_growth(2, vec![NodeId::new(2)]))
        .is_ok()
    {
        return Err("withdrawn fanout until must be rejected".to_owned());
    }

    assert_eq!(live.graph(), before_graph.graph());
    assert_eq!(live.counters(), before_counters);
    Ok(())
}

#[test]
fn growth_preserves_fanout_until_across_lower_withdrawal() -> Result<(), String> {
    let mut live = live_base()?;

    live.grow(fanout_growth(4))
        .map_err(|_| "valid fanout keeps its original until id".to_owned())?;

    assert!(!live.active(NodeId::new(0)));
    assert!(live.active(NodeId::new(3)));
    assert!(live.active(NodeId::new(4)));
    assert_eq!(
        live.graph().nodes[3]
            .fanout
            .as_ref()
            .ok_or_else(|| "fanout is missing".to_owned())?
            .until,
        Some(NodeId::new(4))
    );
    Ok(())
}

#[test]
fn growth_rejects_nonexistent_fanout_until_after_projection() -> Result<(), String> {
    let mut live = live_base()?;
    let before = live.counters();

    let errors = match live.grow(fanout_growth(5)) {
        Ok(_) => return Err("projection must reject a nonexistent until id".to_owned()),
        Err(errors) => errors,
    };

    assert!(errors.iter().any(|issue| issue.code == "UnknownNode"));
    assert_eq!(live.counters(), before);
    assert!(live.active(NodeId::new(0)));
    assert!(!live.active(NodeId::new(3)));
    Ok(())
}
