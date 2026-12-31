use scarlett_flow::expr::{evaluate, parse};
use serde_json::{Value, json};

fn eval(source: &str) -> Result<Value, String> {
    eval_with_context(source, &json!({}))
}

fn eval_with_context(source: &str, context: &Value) -> Result<Value, String> {
    let expression = parse(source)?;
    evaluate(&expression, context)
}

#[test]
fn mixed_signed_and_unsigned_context_values_remain_exact() {
    let context = json!({
        "params": {
            "large": 9_223_372_036_854_775_809u64,
            "negative": -9_223_372_036_854_775_808i64,
        }
    });
    assert_eq!(
        eval_with_context("params.large + params.negative", &context),
        Ok(json!(1))
    );
}

#[test]
fn integer_and_fractional_values_do_not_collapse_at_two_to_the_fifty_third() {
    assert_eq!(
        eval("9007199254740993 > 9007199254740992.0"),
        Ok(json!(true))
    );
}

#[test]
fn integers_next_to_two_to_the_fifty_third_stay_distinct() {
    assert_eq!(
        eval("9007199254740992 == 9007199254740993"),
        Ok(json!(false))
    );
    assert_eq!(
        eval("9007199254740992 != 9007199254740993"),
        Ok(json!(true))
    );
    assert_eq!(eval("9007199254740992 < 9007199254740993"), Ok(json!(true)));
    assert_eq!(eval("9007199254740993 > 9007199254740992"), Ok(json!(true)));
}

#[test]
fn integer_arithmetic_preserves_values_above_two_to_the_fifty_third() {
    assert_eq!(eval("9007199254740992 + 1"), Ok(json!(9007199254740993u64)));
    assert_eq!(eval("9007199254740993 - 1"), Ok(json!(9007199254740992u64)));
    assert_eq!(
        eval("9007199254740992 * 2"),
        Ok(json!(18014398509481984u64))
    );
}

#[test]
fn signed_i64_boundaries_are_exact() {
    assert_eq!(
        eval("9223372036854775807 == 9223372036854775807"),
        Ok(json!(true))
    );
    assert_eq!(
        eval("9223372036854775807 != 9223372036854775806"),
        Ok(json!(true))
    );
    assert_eq!(
        eval("-9223372036854775807 < -9223372036854775806"),
        Ok(json!(true))
    );
    assert_eq!(
        eval("-9223372036854775808 == -9223372036854775808"),
        Ok(json!(true))
    );
    assert_eq!(
        eval("9223372036854775807 + 1"),
        Err("integer overflow".into())
    );
}

#[test]
fn unary_signs_preserve_distinct_integer_operands() {
    assert_eq!(
        eval("-9007199254740993 == -9007199254740992"),
        Ok(json!(false))
    );
    assert_eq!(
        eval("-9007199254740993 < -9007199254740992"),
        Ok(json!(true))
    );
    assert_eq!(
        eval("0 + 9007199254740993 == 9007199254740993"),
        Ok(json!(true))
    );
}

#[test]
fn integer_comparisons_keep_i64_order_at_both_edges() {
    assert_eq!(
        eval("-9223372036854775808 < -9223372036854775807"),
        Ok(json!(true))
    );
    assert_eq!(
        eval("9223372036854775806 < 9223372036854775807"),
        Ok(json!(true))
    );
    assert_eq!(
        eval("-9223372036854775808 != 9223372036854775807"),
        Ok(json!(true))
    );
}
