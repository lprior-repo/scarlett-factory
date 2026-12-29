use scarlett_flow::expr::{evaluate, parse};
use serde_json::json;

fn add_chain(seed: &str, terms: usize) -> String {
    let mut expression = seed.to_owned();
    for index in 0..terms {
        if index > 0 {
            expression.push_str(" + 1");
        }
    }
    expression
}

fn grouped_chain(seed: &str, terms: usize) -> String {
    format!("({})", add_chain(seed, terms))
}

#[test]
fn two_individually_legal_parenthesized_chains_reject_when_their_ast_is_overdeep() {
    let inner = grouped_chain("1", 180);
    let outer = add_chain(&inner, 125);

    assert!(inner.len() < 4096);
    assert!(grouped_chain("1", 125).len() < 4096);
    assert!(outer.len() < 4096);
    assert!(parse(&inner).is_ok());
    assert!(parse(&grouped_chain("1", 125)).is_ok());
    assert!(parse(&outer).is_err());
}

#[test]
fn shallower_composed_parenthesized_chains_evaluate_exactly() {
    let inner = grouped_chain("1", 180);
    let source = add_chain(&inner, 77);

    let expression = match parse(&source) {
        Ok(expression) => expression,
        Err(error) => panic!("shallower chain parse failed: {error}"),
    };
    assert_eq!(evaluate(&expression, &json!({})), Ok(json!(256)));
}

#[test]
fn postfix_after_binary_grouping_remains_legal_and_evaluable() {
    let parsed = parse("default((1 + 1)[0], 7)");
    assert!(parsed.is_ok());
    if let Ok(expression) = parsed {
        assert_eq!(evaluate(&expression, &json!({})), Ok(json!(7)));
    }
}
