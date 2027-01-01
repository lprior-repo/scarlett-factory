use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Growth, LiveGraph, Node, NodeId, Scope};
use serde_json::json;

fn linear_graph() -> Graph {
    let mut root = Node::new("root");
    root.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let downstream = Node::new("downstream");
    let mut first = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first.when = Some("input.kind == 'initial'".to_owned());
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, downstream],
        edges: vec![first],
        scopes: vec![Scope {
            name: "root".to_owned(),
            parent: None,
        }],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

fn live_graph() -> LiveGraph {
    match check(linear_graph()) {
        Ok(checked) => LiveGraph::new(checked),
        Err(issues) => panic!("invalid test graph: {issues:?}"),
    }
}

fn parallel_growth() -> Growth {
    let mut parallel = Node::new("parallel");
    parallel.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut branch = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    branch.when = Some("input.kind == 'parallel'".to_owned());
    let mut join = Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(1));
    join.when = Some("input.kind == 'joined'".to_owned());
    Growth {
        nodes: vec![parallel],
        edges: vec![branch, join],
        ..Growth::default()
    }
}

fn entry_replacement_growth() -> Growth {
    Growth {
        nodes: vec![Node::new("replacement_a"), Node::new("replacement_b")],
        withdraw_nodes: vec![NodeId::new(0)],
        ..Growth::default()
    }
}

#[test]
fn grow_with_entries_replaces_withdrawn_entry_and_preserves_entry_invariants() {
    let mut live = live_graph();

    let result = live.grow_with_entries(
        entry_replacement_growth(),
        vec![NodeId::new(2), NodeId::new(3)],
    );

    assert!(result.is_ok());
    assert_eq!(live.graph().entries, vec![NodeId::new(2), NodeId::new(3)]);
    assert!(!live.active(NodeId::new(0)));
    assert!(live.active(NodeId::new(1)));
    assert!(live.active(NodeId::new(2)));
    assert!(live.active(NodeId::new(3)));
    assert_eq!(live.counters(), (4, 1, 1));
    assert_eq!(live.incoming(NodeId::new(2)).count(), 0);
    assert_eq!(live.incoming(NodeId::new(3)).count(), 0);
}

#[test]
fn grow_with_entries_rejects_invalid_duplicate_and_active_entries_atomically() {
    let cases = [
        vec![NodeId::new(2), NodeId::new(99)],
        vec![NodeId::new(2), NodeId::new(2)],
        vec![NodeId::new(2), NodeId::new(0)],
    ];

    for entries in cases {
        let mut live = live_graph();
        let before_graph = linear_graph();
        let before_counters = live.counters();
        let before_active = [live.active(NodeId::new(0)), live.active(NodeId::new(1))];

        let result = live.grow_with_entries(entry_replacement_growth(), entries);

        assert!(result.is_err());
        assert_eq!(live.graph(), &before_graph);
        assert_eq!(live.counters(), before_counters);
        assert_eq!(
            [live.active(NodeId::new(0)), live.active(NodeId::new(1))],
            before_active
        );
    }
}

#[test]
fn growth_publishes_new_condition_programs_without_losing_existing_evaluations() {
    let mut live = live_graph();
    let context = json!({"input": {"kind": "initial"}});
    assert_eq!(
        live.programs()["input.kind == 'initial'"].evaluate(&context),
        Ok(json!(true))
    );

    assert!(live.grow(parallel_growth()).is_ok());
    assert_eq!(
        live.programs()["input.kind == 'initial'"].evaluate(&context),
        Ok(json!(true))
    );
    let parallel_context = json!({"input": {"kind": "parallel"}});
    assert_eq!(
        live.programs()["input.kind == 'parallel'"].evaluate(&parallel_context),
        Ok(json!(true))
    );
    assert_eq!(
        live.programs()["input.kind == 'joined'"].evaluate(&parallel_context),
        Ok(json!(false))
    );
}

#[test]
fn successful_growth_adds_parallel_path_and_advances_counters() {
    let mut live = live_graph();

    let result = live.grow(parallel_growth());

    assert!(result.is_ok());
    assert_eq!(live.graph().nodes.len(), 3);
    assert_eq!(live.graph().edges.len(), 3);
    assert_eq!(live.counters(), (3, 3, 1));
    assert!(live.active(NodeId::new(0)));
    assert!(live.active(NodeId::new(1)));
    assert!(live.active(NodeId::new(2)));
    assert!(live.edge_active(EdgeId::new(0)));
    assert!(live.edge_active(EdgeId::new(1)));
    assert!(live.edge_active(EdgeId::new(2)));
    assert_eq!(live.incoming(NodeId::new(1)).count(), 2);
}

#[test]
fn duplicate_name_rejection_preserves_graph_and_active_views() {
    let mut live = live_graph();
    let before_graph = linear_graph();
    let before_counters = live.counters();
    let before_active = [live.active(NodeId::new(0)), live.active(NodeId::new(1))];
    let before_edges = [
        live.edge_active(EdgeId::new(0)),
        live.edge_active(EdgeId::new(1)),
    ];
    let before_incoming = live.incoming(NodeId::new(1)).count();
    let duplicate = Growth {
        nodes: vec![Node::new("downstream")],
        ..Growth::default()
    };

    let result = live.grow(duplicate);

    assert!(result.is_err());
    assert_eq!(live.graph(), &before_graph);
    assert_eq!(live.counters(), before_counters);
    assert_eq!(
        [live.active(NodeId::new(0)), live.active(NodeId::new(1))],
        before_active
    );
    assert_eq!(
        [
            live.edge_active(EdgeId::new(0)),
            live.edge_active(EdgeId::new(1))
        ],
        before_edges
    );
    assert_eq!(live.incoming(NodeId::new(1)).count(), before_incoming);
}

#[test]
fn dangling_edge_rejection_preserves_graph_and_active_views() {
    let mut live = live_graph();
    let before_graph = linear_graph();
    let before_counters = live.counters();
    let before_active = [live.active(NodeId::new(0)), live.active(NodeId::new(1))];
    let before_edges = [live.edge_active(EdgeId::new(0))];
    let before_incoming = live.incoming(NodeId::new(1)).count();
    let before_programs = live.programs().len();
    let mut dangling_edge = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(99));
    dangling_edge.when = Some("input.kind == 'phantom'".to_owned());
    let dangling = Growth {
        nodes: vec![Node::new("parallel")],
        edges: vec![dangling_edge],
        ..Growth::default()
    };

    let result = live.grow(dangling);

    assert!(result.is_err());
    assert_eq!(live.graph(), &before_graph);
    assert_eq!(live.counters(), before_counters);
    assert_eq!(
        [live.active(NodeId::new(0)), live.active(NodeId::new(1))],
        before_active
    );
    assert_eq!(live.edge_active(EdgeId::new(0)), before_edges[0]);
    assert_eq!(live.incoming(NodeId::new(1)).count(), before_incoming);
    assert_eq!(live.programs().len(), before_programs);
    assert!(!live.programs().contains_key("input.kind == 'phantom'"));
}
