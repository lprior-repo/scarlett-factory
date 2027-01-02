use scarlett_flow::check::check;
use scarlett_flow::graph::{Edge, Graph, Group, Node, NodeId};
use scarlett_flow::ids::EdgeId;
use serde_json::{Value, json};
use std::rc::Rc;

fn graph_with_config(config: Value) -> Graph {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("source"), Node::new("finish")];
    graph.nodes[0].config = Rc::new(config);
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.nodes[0].groups = vec![Group::first(vec![graph.edges[0].id])];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    graph
}

fn checked_config(config: Value) -> Result<serde_json::Value, Vec<scarlett_flow::Issue>> {
    check(graph_with_config(config)).map(|checked| (*checked.graph().nodes[0].config).clone())
}

#[test]
fn secret_object_with_expression_text_passes_check_unchanged() {
    let config = json!({
        "header": "${{ input.title }}",
        "credentials": {
            "token": { "$secret": "${{ input.token }}" },
            "malformed": { "$secret": "**redacted**" }
        }
    });
    let checked = checked_config(config.clone()).expect("secret objects should pass check");
    assert_eq!(checked, config, "check must leave the config unchanged");
}

#[test]
fn secret_object_with_stray_braces_passes_check_unchanged() {
    let config = json!({
        "credentials": {
            "token": { "$secret": "${{" },
            "other": { "$secret": "}}" }
        }
    });
    let checked = checked_config(config.clone()).expect("secret objects should pass check");
    assert_eq!(checked, config, "check must leave the config unchanged");
}

#[test]
fn secret_object_nested_in_array_passes_check_unchanged() {
    let config = json!({
        "credentials": [
            { "token": { "$secret": "${{ input.token }}" } },
            { "token": { "$secret": "**redacted**" } }
        ]
    });
    let checked = checked_config(config.clone()).expect("secret objects should pass check");
    assert_eq!(checked, config, "check must leave the config unchanged");
}

#[test]
fn real_expression_alongside_secret_is_still_compiled() {
    let config = json!({
        "header": "${{ input.title }}",
        "credentials": { "token": { "$secret": "${{ input.token }}" } }
    });
    let checked = check(graph_with_config(config)).expect("secret objects should pass check");
    assert!(
        checked.programs().contains_key("${{ input.title }}"),
        "real expression should be compiled"
    );
    assert!(
        !checked.programs().contains_key("${{ input.token }}"),
        "secret contents must stay inert"
    );
}

#[test]
fn genuine_invalid_expression_in_config_is_still_rejected() {
    let config = json!({
        "header": "${{ bad[\" }}"
    });
    let issues = match check(graph_with_config(config)) {
        Ok(_) => panic!("expected check to reject invalid expression"),
        Err(issues) => issues,
    };
    assert!(issues.iter().any(|issue| issue.code == "InvalidExpression"));
}
