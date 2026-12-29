use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId};
use serde_json::json;
use std::rc::Rc;

fn graph_with_config(config: serde_json::Value) -> Graph {
    let mut source = Node::new("source");
    source.config = Rc::new(config);
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut graph = Graph::default();
    graph.nodes = vec![source, Node::new("target")];
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    graph
}

fn digest(graph: Graph) -> [u8; 32] {
    match check(graph) {
        Ok(checked) => checked.digest(),
        Err(issues) => panic!("graph rejected: {issues:?}"),
    }
}

#[test]
fn equivalent_object_key_order_has_stable_graph_digest() {
    let first = graph_with_config(json!({"alpha": 1, "nested": {"left": true, "right": "x"}}));
    let second = graph_with_config(json!({"nested": {"right": "x", "left": true}, "alpha": 1}));

    assert_eq!(digest(first), digest(second));
}

#[test]
fn semantic_condition_change_changes_graph_digest() {
    let baseline = graph_with_config(json!({"mode": "normal"}));
    let mut changed = graph_with_config(json!({"mode": "normal"}));
    changed.nodes[0].condition = Some("true".to_owned());

    assert_ne!(digest(baseline), digest(changed));
}

#[test]
fn semantic_routing_change_changes_graph_digest() {
    let baseline = graph_with_config(json!({"mode": "normal"}));
    let mut changed = graph_with_config(json!({"mode": "normal"}));
    changed.nodes[0].groups[0].fallthrough_error = true;

    assert_ne!(digest(baseline), digest(changed));
}

#[test]
fn semantic_node_order_change_changes_graph_digest() {
    let baseline = graph_with_config(json!({"mode": "normal"}));
    let mut changed = graph_with_config(json!({"mode": "normal"}));
    changed.nodes.swap(0, 1);
    changed.edges[0].from = NodeId::new(1);
    changed.edges[0].to = NodeId::new(0);
    changed.entries = vec![NodeId::new(1)];
    changed.finish = Some(NodeId::new(0));
    changed.nodes[1].groups = vec![Group::first(vec![EdgeId::new(0)])];
    changed.nodes[0].groups.clear();

    assert_ne!(digest(baseline), digest(changed));
}

#[test]
fn semantic_firing_limit_change_changes_graph_digest() {
    let baseline = graph_with_config(json!({"mode": "normal"}));
    let mut changed = graph_with_config(json!({"mode": "normal"}));
    changed.nodes[0].max_firings = 2;

    assert_ne!(digest(baseline), digest(changed));
}

#[test]
fn duplicate_submission_has_same_graph_digest() {
    let first = graph_with_config(json!({"mode": "normal"}));
    let second = graph_with_config(json!({"mode": "normal"}));

    assert_eq!(digest(first), digest(second));
}
