use proptest::prelude::*;
use proptest::test_runner::{RngAlgorithm, RngSeed};
use scarlett_flow::check::check;
use scarlett_flow::graph::LiveGraph;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Growth, Node, NodeId, ScopeId};

#[derive(Clone, Copy, Debug)]
enum Operation {
    Add,
    BadEdge,
    WithdrawNode,
    WithdrawEdge,
    WithdrawThenBad,
    BadNodeWithdrawal,
    BadEdgeWithdrawal,
}

fn operation_strategy() -> impl Strategy<Value = Operation> {
    prop_oneof![
        Just(Operation::Add),
        Just(Operation::BadEdge),
        Just(Operation::WithdrawNode),
        Just(Operation::WithdrawEdge),
        Just(Operation::WithdrawThenBad),
        Just(Operation::BadNodeWithdrawal),
        Just(Operation::BadEdgeWithdrawal)
    ]
}

fn admitted_graph() -> Graph {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("entry"), Node::new("finish")];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.nodes[0].groups = vec![Group::first(vec![EdgeId::new(0)])];
    graph
}

fn expected_incoming(live: &LiveGraph, id: NodeId) -> Vec<EdgeId> {
    live.incoming(id).map(|edge| edge.id).collect()
}

fn assert_invariants(live: &LiveGraph, old_next: (u32, u32, u32)) {
    let graph = live.graph();
    let counters = live.counters();
    assert!(counters.0 >= old_next.0 && counters.1 >= old_next.1 && counters.2 >= old_next.2);
    assert_eq!(graph.nodes.len(), counters.0 as usize);
    assert_eq!(graph.edges.len(), counters.1 as usize);
    assert_eq!(graph.scopes.len(), counters.2 as usize);
    for (index, node) in graph.nodes.iter().enumerate() {
        let id = NodeId::new(index as u32);
        let live_incoming: Vec<EdgeId> = graph
            .edges
            .iter()
            .filter(|edge| edge.to == id && live.edge_active(edge.id))
            .map(|edge| edge.id)
            .collect();
        assert_eq!(expected_incoming(live, id), live_incoming);
        if live.active(id) {
            assert!(node.scope.as_usize() < graph.scopes.len());
        }
    }
    for (index, edge) in graph.edges.iter().enumerate() {
        assert_eq!(edge.id, EdgeId::new(index as u32));
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: ProptestConfig::default().cases.max(1_000), max_shrink_iters: 128, rng_algorithm: RngAlgorithm::ChaCha, rng_seed: RngSeed::Fixed(0x5ca771e4), .. ProptestConfig::default() })]
    #[test]
    fn random_growth_sequences_are_atomic(operations in prop::collection::vec(operation_strategy(), 1..32)) {
        let checked = check(admitted_graph()).map_err(|issues| TestCaseError::fail(format!("admission failed: {issues:?}")))?;
        let mut live = LiveGraph::new(checked);
        let mut expected_withdrawn_nodes = Vec::new();
        let mut expected_withdrawn_edges = Vec::new();
        for operation in operations {
            let before_graph = {
                let graph = live.graph();
                Graph {
                    params: Default::default(),
                    env: Default::default(),
                    nodes: graph.nodes.to_owned(),
                    edges: graph.edges.to_owned(),
                    scopes: graph.scopes.to_owned(),
                    entries: graph.entries.to_owned(),
                    finish: graph.finish,
                }
            };
            let before_counters = live.counters();
            let node_count = before_counters.0;
            let edge_count = before_counters.1;
            let original_node_activity: Vec<bool> = (0..node_count).map(|id| live.active(NodeId::new(id))).collect();
            let original_edge_activity: Vec<bool> = (0..edge_count).map(|id| live.edge_active(EdgeId::new(id))).collect();
            let mut piece = Growth::default();
            match operation {
                Operation::Add => {
                    let node_id = NodeId::new(node_count);
                    let edge_id = EdgeId::new(edge_count);
                    let mut node = Node::new(format!("added-{node_count}"));
                    node.scope = ScopeId::new(0);
                    piece.nodes.push(node);
                    piece.edges.push(Edge::new(edge_id, NodeId::new(0), node_id));
                }
                Operation::BadEdge => piece.edges.push(Edge::new(EdgeId::new(edge_count), NodeId::new(0), NodeId::new(u32::MAX))),
                Operation::WithdrawNode if node_count > 0 => piece.withdraw_nodes.push(NodeId::new(node_count - 1)),
                Operation::WithdrawEdge if edge_count > 0 => piece.withdraw_edges.push(EdgeId::new(edge_count - 1)),
                Operation::WithdrawThenBad if node_count > 0 => {
                    piece.withdraw_nodes.push(NodeId::new(node_count - 1));
                    piece.edges.push(Edge::new(EdgeId::new(edge_count), NodeId::new(0), NodeId::new(u32::MAX)));
                }
                Operation::BadNodeWithdrawal => piece.withdraw_nodes.push(NodeId::new(u32::MAX)),
                Operation::BadEdgeWithdrawal => piece.withdraw_edges.push(EdgeId::new(u32::MAX)),
                _ => continue,
            }
            let withdrawn_nodes = piece.withdraw_nodes.to_owned();
            let withdrawn_edges = piece.withdraw_edges.to_owned();
            let expected_node_len = before_graph.nodes.len() + usize::from(matches!(operation, Operation::Add));
            match live.grow(piece) {
                Ok(()) => {
                    assert_eq!(live.graph().nodes.len(), expected_node_len);
                    for (before, after) in before_graph.nodes.iter().zip(live.graph().nodes.iter()) {
                        assert_eq!(before.name, after.name);
                        assert_eq!(before.scope, after.scope);
                        assert_eq!(before.kind, after.kind);
                        assert_eq!(before.config, after.config);
                    }
                    assert!(live.graph().edges.starts_with(&before_graph.edges));
                    assert!(live.graph().scopes.starts_with(&before_graph.scopes));
                    expected_withdrawn_nodes.extend(withdrawn_nodes);
                    expected_withdrawn_edges.extend(withdrawn_edges);
                    for id in &expected_withdrawn_nodes { assert!(!live.active(*id)); }
                    for id in &expected_withdrawn_edges { assert!(!live.edge_active(*id)); }
                    assert_invariants(&live, before_counters);
                }
                Err(_) => {
                    assert_eq!(live.graph(), &before_graph);
                    assert_eq!(live.counters(), before_counters);
                    for id in expected_withdrawn_nodes.iter().copied() { assert!(!live.active(id)); }
                    for id in expected_withdrawn_edges.iter().copied() { assert!(!live.edge_active(id)); }
                    for (id, expected) in original_node_activity.iter().copied().enumerate() {
                        assert_eq!(live.active(NodeId::new(id as u32)), expected);
                    }
                    for (id, expected) in original_edge_activity.iter().copied().enumerate() {
                        assert_eq!(live.edge_active(EdgeId::new(id as u32)), expected);
                    }
                }
            }
        }
    }
}
