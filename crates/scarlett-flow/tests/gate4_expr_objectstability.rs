use scarlett_flow::check::check;
use scarlett_flow::expr::{evaluate, parse};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId};
use scarlett_flow::program::Program;
use serde_json::{Value, json};

fn eval(source: &str, context: &Value) -> Result<Value, String> {
    let expression = parse(source)?;
    evaluate(&expression, context)
}

fn compiled_eval(source: &str, context: &Value) -> Result<Value, String> {
    let expression = parse(source)?;
    let program = Program::compile(&expression)?;
    program.evaluate(context)
}

#[test]
fn object_and_list_equality_is_recursive_and_order_independent() {
    let context = json!({
        "inputs": {
            "left": {"a": 1, "nested": {"x": [true, {"z": "ok"}]}},
            "right": {"nested": {"x": [true, {"z": "ok"}]}, "a": 1}
        }
    });
    let source =
        "inputs.left == inputs.right && [1, {a: [true, {z: 'ok'}]}] == [1, {a: [true, {z: 'ok'}]}]";
    assert_eq!(eval(source, &context), Ok(json!(true)));
    assert_eq!(compiled_eval(source, &context), Ok(json!(true)));
}

#[test]
fn missing_field_is_not_equal_to_explicit_null() {
    let context = json!({"inputs": {"present": null}});
    assert_eq!(eval("inputs.missing == null", &context), Ok(json!(true)));
    assert_eq!(
        eval("inputs == {present: null, missing: null}", &context),
        Ok(json!(false))
    );
    assert_eq!(
        compiled_eval("inputs == {present: null, missing: null}", &context),
        Ok(json!(false))
    );
}

#[test]
fn equality_does_not_compare_collection_string_renderings() {
    let context = json!({});
    assert_eq!(eval("{a: 1} == '{\"a\":1}'", &context), Ok(json!(false)));
    assert_eq!(eval("[1, 2] == '[1,2]'", &context), Ok(json!(false)));
    assert_eq!(
        compiled_eval("{a: 1} == '{\"a\":1}'", &context),
        Ok(json!(false))
    );
}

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
fn object_key_order_does_not_change_condition_admission() {
    let first = check(graph_with_condition(
        "{left: [1, {x: true}], right: null} == {right: null, left: [1, {x: true}]}",
    ));
    let second = check(graph_with_condition(
        "{right: null, left: [1, {x: true}]} == {left: [1, {x: true}], right: null}",
    ));
    assert!(first.is_ok());
    assert!(second.is_ok());
}
