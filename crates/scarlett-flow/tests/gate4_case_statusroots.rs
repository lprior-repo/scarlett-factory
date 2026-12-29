use scarlett_flow::check::check;
use scarlett_flow::expr::parse;
use scarlett_flow::graph::{Edge, Graph, Group, Node, NodeId};
use scarlett_flow::ids::EdgeId;
use scarlett_flow::program::Program;
use serde_json::{Value, json};

fn graph_with_expression(source: &str) -> Graph {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("start"), Node::new("finish")];
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.nodes[0].groups = vec![Group::first(vec![graph.edges[0].id])];
    graph.nodes[0].config = std::rc::Rc::new(json!({"expression": format!("${{{{ {source} }}}}")}));
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    graph
}

fn context() -> Value {
    json!({
        "token": {"kind": "token-value"},
        "inputs": {"kind": "inputs-value"},
        "nodes": {"kind": "nodes-value"},
        "kv": {"kind": "kv-value"},
        "env": {"kind": "env-value"},
        "params": {"kind": "params-value"},
        "status": "success",
        "output": {"kind": "output-value"},
        "outcome": "outcome-value",
        "item": {"kind": "item-value"},
        "index": 3,
        "generation": 4,
        "attempt": 5,
        "node": "node-value",
        "run": {"kind": "run-value"},
        "scope_cancelled": true
    })
}

#[test]
fn every_spec_expression_root_is_admitted_and_evaluated() {
    let cases = [
        ("token.kind", json!("token-value")),
        ("input.kind", json!("token-value")),
        ("inputs.kind", json!("inputs-value")),
        ("nodes.kind", json!("nodes-value")),
        ("kv.kind", json!("kv-value")),
        ("env.kind", json!("env-value")),
        ("params.kind", json!("params-value")),
        ("status", json!("success")),
        ("output.kind", json!("output-value")),
        ("outcome", json!("outcome-value")),
        ("item.kind", json!("item-value")),
        ("index", json!(3)),
        ("generation", json!(4)),
        ("attempt", json!(5)),
        ("node", json!("node-value")),
        ("run.kind", json!("run-value")),
        ("scope_cancelled", json!(true)),
    ];

    for (source, expected) in cases {
        let checked = check(graph_with_expression(source))
            .unwrap_or_else(|issues| panic!("{source} should be admitted: {issues:?}"));
        let wrapped = format!("${{{{ {source} }}}}");
        let program = checked
            .programs()
            .get(&wrapped)
            .unwrap_or_else(|| panic!("missing compiled program for {source}"));
        assert_eq!(program.evaluate(&context()), Ok(expected), "{source}");
    }
}

#[test]
fn unsupported_root_aliases_are_rejected_at_admission_and_compile() {
    for source in [
        "github.status",
        "secrets.token",
        "runner.os",
        "job.status",
        "context.value",
    ] {
        let rejected_before_compile = match parse(source) {
            Ok(expression) => Program::compile(&expression).is_err(),
            Err(_) => true,
        };
        assert!(
            rejected_before_compile,
            "unsupported root {source} compiled"
        );

        let result = check(graph_with_expression(source));
        let issues = result.expect_err("unsupported root should be rejected by checker");
        assert!(
            issues.iter().any(|issue| issue.code == "InvalidExpression"),
            "unsupported root {source} had no InvalidExpression issue: {issues:?}"
        );
    }
}
