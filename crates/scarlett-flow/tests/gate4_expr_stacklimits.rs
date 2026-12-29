use scarlett_flow::expr::{evaluate, parse};
use scarlett_flow::program::Program;
use serde_json::{Value, json};

fn program_evaluate(source: &str) -> Result<Value, String> {
    let expression = parse(source)?;
    Program::compile(&expression)?.evaluate(&json!({}))
}

fn nested_parens(depth: usize) -> String {
    format!("{}1{}", "(".repeat(depth), ")".repeat(depth))
}

fn nested_lists(depth: usize) -> String {
    format!("{}1{}", "[".repeat(depth), "]".repeat(depth))
}

fn nested_objects(depth: usize) -> String {
    format!("{}{}{}", "{x: ".repeat(depth), "1", "}".repeat(depth))
}

#[test]
fn parens_at_exactly_256_evaluate_and_257_is_rejected() {
    let context = json!({});
    assert_eq!(program_evaluate(&nested_parens(256)), Ok(json!(1)));
    assert_eq!(
        evaluate(
            &parse(&nested_parens(256)).unwrap_or_else(|error| panic!("parse: {error}")),
            &context
        ),
        Ok(json!(1))
    );
    assert!(parse(&nested_parens(257)).is_err());
    assert!(program_evaluate(&nested_parens(257)).is_err());
}

#[test]
fn containers_at_exactly_256_evaluate_and_257_are_rejected() {
    let mut list =
        program_evaluate(&nested_lists(256)).unwrap_or_else(|error| panic!("list: {error}"));
    for _ in 0..256 {
        let Value::Array(mut items) = list else {
            panic!("expected nested array at depth, got {list}");
        };
        assert_eq!(items.len(), 1);
        list = items.remove(0);
    }
    assert_eq!(list, json!(1));
    assert!(parse(&nested_lists(257)).is_err());
    assert!(program_evaluate(&nested_lists(257)).is_err());

    let mut object =
        program_evaluate(&nested_objects(256)).unwrap_or_else(|error| panic!("object: {error}"));
    for _ in 0..256 {
        let Value::Object(mut map) = object else {
            panic!("expected nested object at depth, got {object}");
        };
        object = map.remove("x").unwrap_or(Value::Null);
    }
    assert_eq!(object, json!(1));
    assert!(parse(&nested_objects(257)).is_err());
    assert!(program_evaluate(&nested_objects(257)).is_err());
}

#[test]
fn unbalanced_twelve_thousand_term_chain_is_denied_on_bounded_stack() {
    let source = format!("{}+", vec!["1"; 12_000].join("+"));
    let handle = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let expression = parse(&source)?;
            Ok::<_, String>(Program::compile(&expression)?.evaluate(&json!({})))
        })
        .unwrap_or_else(|error| panic!("spawn: {error}"));
    let joined = handle.join();
    assert!(joined.is_ok(), "bounded-stack thread must not abort");
    let result = joined.unwrap_or_else(|_| panic!("bounded-stack thread panicked"));
    assert!(result.is_err(), "oversized unbalanced chain must be denied");
}

#[test]
fn illegal_structure_fails_gracefully_without_accepting_valid_neighbor() {
    assert_eq!(program_evaluate("((1))"), Ok(json!(1)));
    for source in [
        "((1)",
        "(1",
        "1)",
        "((1))]",
        "[1, 2",
        "[1, 2]]",
        "{x: 1",
        "{x: 1}}",
        "1 +",
        "+ 1",
        "",
        "   ",
        "1 2",
        "((1) + )",
        "[[1]",
        "{x: {x: 1}",
    ] {
        assert!(
            parse(source).is_err(),
            "expected parse error for {source:?}"
        );
        assert!(
            program_evaluate(source).is_err(),
            "expected rejection for {source:?}"
        );
    }
}

#[test]
fn normalize_label_bounds_utf8_lowercase_expansion() {
    let near = "İ".repeat(80_000);
    let context = json!({"inputs": {"label": near}});
    let expression =
        parse("normalize_label(inputs.label)").unwrap_or_else(|error| panic!("parse: {error}"));
    let value = evaluate(&expression, &context).unwrap_or_else(|error| panic!("evaluate: {error}"));
    let output = value
        .as_str()
        .unwrap_or_else(|| panic!("expected normalized text"));
    assert_eq!(output.len(), 240_000);
    assert_eq!(output.chars().count(), 160_000);

    let near_program =
        Program::compile(&expression).unwrap_or_else(|error| panic!("compile: {error}"));
    let near_value = near_program
        .evaluate(&context)
        .unwrap_or_else(|error| panic!("program evaluate: {error}"));
    assert_eq!(near_value, value);

    let over_context = json!({"inputs": {"label": "İ".repeat(90_000)}});
    assert!(evaluate(&expression, &over_context).is_err());
    assert!(near_program.evaluate(&over_context).is_err());
}
