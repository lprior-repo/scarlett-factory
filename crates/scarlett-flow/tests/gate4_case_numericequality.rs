use scarlett_flow::expr::parse;
use scarlett_flow::program::Program;
use serde_json::{Value, json};

fn evaluate(source: &str, context: &Value) -> Result<Value, String> {
    let expression = parse(source)?;
    let program = Program::compile(&expression)?;
    program.evaluate(context)
}

#[test]
fn exact_equality_keeps_adjacent_integers_above_two_to_the_fifty_third_distinct() {
    let context = json!({
        "input": {
            "lower": 9_007_199_254_740_992u64,
            "higher": 9_007_199_254_740_993u64,
        }
    });

    assert_eq!(
        evaluate("input.lower == input.higher", &context),
        Ok(json!(false))
    );
    assert_eq!(
        evaluate("input.lower != input.higher", &context),
        Ok(json!(true))
    );
    assert_eq!(
        evaluate("input.higher == 9007199254740993", &context),
        Ok(json!(true))
    );
}

#[test]
fn equality_keeps_different_text_and_boolean_values_distinct() {
    let context = json!({
        "input": {
            "first_text": "alpha",
            "second_text": "beta",
            "first_bool": true,
            "second_bool": false,
        }
    });

    assert_eq!(
        evaluate("input.first_text == input.second_text", &context),
        Ok(json!(false))
    );
    assert_eq!(
        evaluate("input.first_text != input.second_text", &context),
        Ok(json!(true))
    );
    assert_eq!(
        evaluate("input.first_bool == input.second_bool", &context),
        Ok(json!(false))
    );
    assert_eq!(
        evaluate("input.first_bool != input.second_bool", &context),
        Ok(json!(true))
    );
}

#[test]
fn mixed_integer_and_fractional_ordering_uses_numeric_values_exactly() {
    let context = json!({
        "input": {
            "integer": 9_007_199_254_740_993u64,
            "fraction": 9_007_199_254_740_992.5f64,
        }
    });

    assert_eq!(
        evaluate("input.integer > input.fraction", &context),
        Ok(json!(true))
    );
    assert_eq!(
        evaluate("input.fraction < input.integer", &context),
        Ok(json!(true))
    );
    assert_eq!(
        evaluate("input.integer < input.fraction", &context),
        Ok(json!(false))
    );
}

#[test]
fn sort_by_key_orders_numbers_numerically_and_keeps_equal_keys_stable() {
    let context = json!({
        "input": {
            "items": [
            {"id": "ten", "priority": 10},
            {"id": "high", "priority": 9_007_199_254_740_993u64},
            {"id": "two-first", "priority": 2},
            {"id": "two-second", "priority": 2},
            {"id": "nine", "priority": 9_007_199_254_740_992u64}
            ]
        }
    });

    assert_eq!(
        evaluate("sort_by_key(input.items, 'priority')", &context),
        Ok(json!([
            {"id": "two-first", "priority": 2},
            {"id": "two-second", "priority": 2},
            {"id": "ten", "priority": 10},
            {"id": "nine", "priority": 9_007_199_254_740_992u64},
            {"id": "high", "priority": 9_007_199_254_740_993u64}
        ]))
    );
}

#[test]
fn sort_by_key_keeps_empty_input_empty() {
    let context = json!({"input": {"items": []}});

    assert_eq!(
        evaluate("sort_by_key(input.items, 'priority')", &context),
        Ok(json!([]))
    );
}
