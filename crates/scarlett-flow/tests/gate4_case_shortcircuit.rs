use scarlett_flow::check::check;
use scarlett_flow::expr::parse;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId};
use scarlett_flow::program::Program;
use serde_json::json;

fn graph_with_condition(condition: &str) -> Graph {
    let mut source = Node::new("source");
    source.condition = Some(condition.to_owned());
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];

    let mut graph = Graph::default();
    graph.nodes = vec![source, Node::new("finish")];
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(1));
    graph
}

#[test]
fn textual_boolean_words_compile_evaluate_and_preserve_precedence() {
    for (source, expected) in [
        ("false and (1 / 0)", json!(false)),
        ("true or (1 / 0)", json!(true)),
        ("false or 1 < 2 and true", json!(true)),
    ] {
        let expression = match parse(source) {
            Ok(expression) => expression,
            Err(error) => panic!("expression should parse: {source}: {error}"),
        };
        let program = match Program::compile(&expression) {
            Ok(program) => program,
            Err(error) => panic!("expression should compile: {source}: {error}"),
        };
        assert_eq!(program.evaluate(&json!({})), Ok(expected), "{source}");
    }
}

#[test]
fn false_and_skips_nested_default_runtime_error() {
    let source = "false && default(default(1 / 0, 'inner'), 'outer')";
    let checked = match check(graph_with_condition(source)) {
        Ok(checked) => checked,
        Err(issues) => panic!("valid short-circuit condition rejected: {issues:?}"),
    };
    let expression = match parse(source) {
        Ok(expression) => expression,
        Err(error) => panic!("condition should parse: {error}"),
    };
    assert_eq!(
        checked.programs()[source].evaluate(&json!({}),),
        Ok(json!(false))
    );
    assert_eq!(
        scarlett_flow::expr::evaluate(&expression, &json!({}),),
        Ok(json!(false))
    );
}

#[test]
fn true_or_skips_nested_default_runtime_error() {
    let source = "true || default(default(1 / 0, 'inner'), 'outer')";
    let checked = match check(graph_with_condition(source)) {
        Ok(checked) => checked,
        Err(issues) => panic!("valid short-circuit condition rejected: {issues:?}"),
    };
    assert_eq!(
        checked.programs()[source].evaluate(&json!({}),),
        Ok(json!(true))
    );
}

#[test]
fn unknown_roots_are_rejected_in_both_dead_boolean_branches() {
    for source in [
        "false && default(default(missing_root.value, 'inner'), 'outer')",
        "true || default(default(missing_root.value, 'inner'), 'outer')",
    ] {
        let issues = match check(graph_with_condition(source)) {
            Ok(_) => panic!("unknown root accepted in {source}"),
            Err(issues) => issues,
        };
        assert!(
            issues.iter().any(|issue| issue.code == "InvalidExpression"),
            "unknown root should produce an expression issue: {source}"
        );
    }
}

#[test]
fn empty_condition_is_rejected_as_an_invalid_expression() {
    let issues = match check(graph_with_condition("")) {
        Ok(_) => panic!("empty condition accepted"),
        Err(issues) => issues,
    };
    assert!(
        issues.iter().any(|issue| issue.code == "InvalidExpression"),
        "empty condition should produce an expression issue"
    );
}
