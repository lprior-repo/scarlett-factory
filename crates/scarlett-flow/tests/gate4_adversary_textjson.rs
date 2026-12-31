use scarlett_flow::expr::{evaluate, parse};
use scarlett_flow::program::Program;
use serde_json::{json, Value};

fn both(source: &str, context: &Value) -> (Result<Value, String>, Result<Value, String>) {
    let expression = match parse(source) {
        Ok(expression) => expression,
        Err(error) => return (Err(error.to_string()), Err(error.to_string())),
    };
    let ast = evaluate(&expression, context);
    let bytecode = Program::compile(&expression).and_then(|program| program.evaluate(context));
    (ast, bytecode)
}

#[test]
fn concat_preserves_exact_text_and_array_boundaries_across_execution_paths() {
    for (source, ast_expected, bytecode_expected) in [
        ("concat('', 'right')", json!("right"), json!("right")),
        ("concat('left', '')", json!("left"), json!("left")),
        (
            "concat([], [1, null, 'x'])",
            json!([1, null, "x"]),
            json!([1, null, "x"]),
        ),
        ("concat([true], [])", json!([true]), json!([true])),
    ] {
        let (ast, bytecode) = both(source, &json!({}));
        assert_eq!(ast, Ok(ast_expected), "{source}");
        assert_eq!(bytecode, Ok(bytecode_expected), "{source}");
    }
}

#[test]
fn concat_keeps_nested_list_objects_and_conflicting_keys_exact() {
    let source = "concat([{name: 'left', value: {x: 1}}], [{name: 'right', value: {x: 2}}])";
    let expected = json!([
        {"name": "left", "value": {"x": 1}},
        {"name": "right", "value": {"x": 2}}
    ]);
    let (ast, bytecode) = both(source, &json!({}));
    assert_eq!(ast, Ok(expected));
    assert_eq!(bytecode, Ok(json!([
        {"name": "left", "value": {"x": 1}},
        {"name": "right", "value": {"x": 2}}
    ])));

    let (ast, bytecode) = both("{key: 'first', key: 'second'}", &json!({}));
    assert_eq!(ast, Ok(json!({"key": "second"})));
    assert_eq!(bytecode, Ok(json!({"key": "second"})));
}

#[test]
fn concat_returns_empty_array_for_two_empty_inputs_across_execution_paths() {
    let (ast, bytecode) = both("concat([], [])", &json!({}));
    let expected = json!([]);
    assert_eq!(ast, Ok(expected));
    assert_eq!(bytecode, Ok(json!([])));
}

#[test]
fn concat_merges_conflicting_object_keys_across_execution_paths() {
    let (ast, bytecode) = both(
        "concat({key: 'left', keep: 1}, {key: 'right', add: 2})",
        &json!({}),
    );
    let expected = json!({"key": "right", "keep": 1, "add": 2});
    assert_eq!(ast, Ok(expected));
    assert_eq!(bytecode, Ok(json!({"key": "right", "keep": 1, "add": 2})));
}
