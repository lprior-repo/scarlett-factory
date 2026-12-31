use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, Graph, Group, Node, NodeId};
use scarlett_flow::ids::EdgeId;
use serde_json::json;
use std::rc::Rc;

const MAX_CONFIG_BYTES: usize = 256 * 1024;

fn graph_with_config(config: serde_json::Value) -> Graph {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("source"), Node::new("finish")];
    graph.nodes[0].config = Rc::new(config);
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.nodes[0].groups = vec![Group::first(vec![graph.edges[0].id])];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    graph
}

fn config_with_serialized_bytes(bytes: usize) -> serde_json::Value {
    let overhead = 12;
    let escaped_and_multibyte = 4;
    let plain = bytes - overhead - escaped_and_multibyte;
    json!({"value": format!("\"é{}", "a".repeat(plain))})
}

fn has_payload_limit(issues: &[scarlett_flow::Issue]) -> bool {
    issues.iter().any(|issue| issue.code == "PayloadLimit")
}

#[test]
fn config_at_exact_serialized_byte_limit_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    let config = config_with_serialized_bytes(MAX_CONFIG_BYTES);
    assert_eq!(serde_json::to_vec(&config)?.len(), MAX_CONFIG_BYTES);

    assert!(check(graph_with_config(config)).is_ok());
    Ok(())
}

#[test]
fn config_one_serialized_byte_over_limit_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
    let config = config_with_serialized_bytes(MAX_CONFIG_BYTES + 1);
    assert_eq!(serde_json::to_vec(&config)?.len(), MAX_CONFIG_BYTES + 1);

    let issues = match check(graph_with_config(config)) {
        Ok(_) => return Err("expected check to reject oversized config".into()),
        Err(issues) => issues,
    };
    assert!(has_payload_limit(&issues));
    Ok(())
}
