use scarlett_flow::expr::{evaluate, parse};
use scarlett_flow::program::Program;
use serde_json::json;

fn admitted(source: &str) -> bool {
    parse(source)
        .ok()
        .and_then(|expr| Program::compile(&expr).ok())
        .is_some()
}

fn calls(inner: &str, count: usize) -> String {
    format!("{}{}{}", "len(".repeat(count), inner, ")".repeat(count))
}

fn collections(inner: &str, count: usize) -> String {
    format!("{}{}{}", "[".repeat(count), inner, "]".repeat(count))
}

fn field_indexes(count: usize) -> String {
    format!("inputs{}", ".items[0]".repeat(count))
}

fn infix(inner: &str, count: usize) -> String {
    let mut source = inner.to_owned();
    for _ in 0..count {
        source = format!("({source} + 1)");
    }
    source
}

#[test]
fn each_expression_chain_below_limit_is_admitted() {
    assert!(admitted(&calls("1", 100)));
    assert!(admitted(&collections("1", 100)));
    assert!(admitted(&field_indexes(80)));
    assert!(admitted(&infix("1", 100)));
}

#[test]
fn mixed_chains_over_limit_are_rejected_during_admission() {
    let source = calls(&collections(&infix(&field_indexes(80), 100), 100), 100);
    assert!(!admitted(&source));
}

#[test]
fn zero_length_expression_chain_is_admitted() {
    assert!(admitted(&calls("1", 0)));
}

#[test]
fn shallow_mixed_expression_evaluates_expected_value() {
    let context = json!({"inputs": {"items": [{"value": 4}]}});
    let source = "len([inputs.items[0].value, (1 + 2)]) + inputs.items[0].value";
    let expression = parse(source).unwrap_or_else(|error| panic!("parse: {error}"));
    assert_eq!(evaluate(&expression, &context), Ok(json!(6)));
}
