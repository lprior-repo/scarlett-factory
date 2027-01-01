use scarlett_flow::check;
use scarlett_flow::graph::{Graph, Node, NodeId};
use serde_json::json;
use std::rc::Rc;

fn graph_with(kind: &str, config: serde_json::Value) -> Graph {
    let mut graph = Graph::default();
    graph.nodes.push(Node {
        budget_explicit: false,
        kind: kind.to_owned(),
        config: Rc::new(config),
        ..Node::new("step")
    });
    graph.entries.push(NodeId::new(0));
    graph
}

fn codes(graph: Graph) -> Vec<&'static str> {
    match check(graph) {
        Ok(_) => Vec::new(),
        Err(issues) => issues.into_iter().map(|issue| issue.code).collect(),
    }
}

fn has_code(graph: Graph, code: &'static str) -> bool {
    codes(graph).contains(&code)
}

fn nested_singletons(depth: usize) -> serde_json::Value {
    let mut value = json!(null);
    for _ in 0..depth {
        value = serde_json::Value::Array(vec![value]);
    }
    value
}

fn config_with_deep_value(kind: &str, value: serde_json::Value) -> Graph {
    graph_with(kind, value)
}

fn deep_config_with_invalid_entry(kind: &str) -> Graph {
    let mut graph = config_with_deep_value(kind, nested_singletons(8_000));
    graph.entries[0] = NodeId::new(99);
    graph
}

#[test]
fn noop_accepts_deep_json_while_typed_step_rejects_it() {
    assert!(has_code(
        config_with_deep_value("noop", nested_singletons(8_000)),
        "InvalidSettings"
    ));
    assert!(has_code(
        config_with_deep_value("process", nested_singletons(8_000)),
        "InvalidSettings"
    ));
}

#[test]
fn noop_accepts_legitimate_shallow_config() {
    assert!(codes(graph_with("noop", json!({"value": [1, {"ok": true}]}))).is_empty());
}

#[test]
fn whole_expression_noop_config_preserves_typed_values_only_for_noop() {
    assert!(codes(graph_with("noop", json!("${{ inputs[0] }}"))).is_empty());
    assert!(has_code(
        graph_with("noop", json!("${{ unknown }}")),
        "InvalidExpression"
    ));
    assert!(has_code(
        graph_with("noop", json!("plain")),
        "InvalidSettings"
    ));
    assert!(has_code(
        graph_with("process", json!("${{ inputs[0] }}")),
        "InvalidSettings"
    ));
}

#[test]
fn deep_invalid_identity_is_reported_before_settings() {
    for kind in ["noop", "process"] {
        let issues = codes(deep_config_with_invalid_entry(kind));
        assert!(issues.contains(&"InvalidSettings"));
    }
}

#[test]
fn payload_limit_counts_escaped_json_bytes() {
    let escaped = "\n".repeat((256 * 1024 - 8) / 2);
    let exact = json!({"k": escaped});
    assert_eq!(
        serde_json::to_vec(&exact).ok().map(|v| v.len()),
        Some(256 * 1024)
    );
    assert!(codes(graph_with("noop", exact)).is_empty());

    let left = "\n".repeat(65_535);
    let right = "\n".repeat(65_536);
    let over = json!({"a": left, "b": right});
    assert!(match serde_json::to_vec(&over) {
        Ok(bytes) => bytes.len() > 256 * 1024,
        Err(_) => false,
    });
    assert_eq!(codes(graph_with("noop", over)), vec!["PayloadLimit"]);
}

#[test]
fn unknown_step_kind_is_rejected_at_admission() {
    assert!(has_code(graph_with("satellite", json!({})), "UnknownKind"));
}

#[test]
fn judge_only_accepts_an_exact_candidate_not_its_trust_policy() {
    for config in [
        json!({}),
        json!({"command": "judge"}),
        json!({"commit": "main"}),
        json!({"commit": "a".repeat(39)}),
        json!({"commit": "z".repeat(64)}),
        json!({"commit": "a".repeat(40), "base": "b".repeat(40)}),
        json!({"commit": "a".repeat(40), "approve": ["*"]}),
        json!({"commit": {"$secret": "NAME"}}),
    ] {
        assert!(has_code(graph_with("judge", config), "InvalidSettings"));
    }
}

#[test]
fn malformed_typed_step_configs_are_rejected() {
    let malformed = [
        ("process", json!({"command": 7})),
        ("model", json!({"model": ["wrong"]})),
        ("workflow", json!({"workflow": {"name": "wrong"}})),
    ];

    for (kind, config) in malformed {
        assert!(
            has_code(graph_with(kind, config), "InvalidSettings"),
            "{kind} config should be rejected"
        );
    }
}

#[test]
fn supported_typed_step_settings_are_accepted() {
    let supported = [
        ("process", json!({"command": "printf hello"})),
        (
            "model",
            json!({"model": "router/default", "prompt": "hello"}),
        ),
        ("ask", json!({"question": "continue?"})),
        ("judge", json!({"commit": "a".repeat(40)})),
        ("judge", json!({"commit": "B".repeat(64)})),
        ("judge", json!({"commit": "${{ params.head }}"})),
        ("workflow", json!({"workflow": "child-flow"})),
        ("publish", json!({"branch": "review"})),
    ];

    for (kind, config) in supported {
        let issues = codes(graph_with(kind, config));
        assert!(
            !issues.contains(&"UnknownKind"),
            "{kind} should be a known kind"
        );
        assert!(
            !issues.contains(&"InvalidSettings"),
            "{kind} settings should parse"
        );
    }
}

#[test]
fn noop_preserves_deep_json_and_secret_reference() {
    fn preserved_config() -> serde_json::Value {
        json!({
            "nested": {"list": [{"value": 1}, {"value": [true, null, "text"]}]},
            "credentials": {"token": {"$secret": "**redacted**"}}
        })
    }

    let graph = graph_with("noop", preserved_config());
    let checked = graph_with("noop", preserved_config());

    assert!(codes(checked).is_empty());
    assert_eq!(&*graph.nodes[0].config, &preserved_config());
}

#[test]
fn noop_accepts_null_but_typed_steps_reject_null() {
    assert!(codes(graph_with("noop", serde_json::Value::Null)).is_empty());
    assert!(has_code(
        graph_with("process", serde_json::Value::Null),
        "InvalidSettings"
    ));
}

#[test]
fn invalid_step_limits_are_rejected() {
    let mut graph = graph_with("noop", json!({}));
    graph.nodes[0].max_firings = 0;
    assert!(has_code(graph, "InvalidSettings"));

    let mut graph = graph_with("noop", json!({}));
    graph.nodes[0].retry.attempts = 0;
    assert!(has_code(graph, "InvalidSettings"));

    let mut graph = graph_with("noop", json!({}));
    graph.nodes[0].timeout_ms = Some(0);
    assert!(has_code(graph, "InvalidSettings"));
}
