use scarlett_flow::expr::parse;
use scarlett_flow::program::Program;
use serde_json::{Value, json};

const MAX_PAYLOAD_BYTES: usize = 256 * 1024;

fn escaped_value(extra_bytes: usize) -> Value {
    let plain_bytes = MAX_PAYLOAD_BYTES - 4 + extra_bytes;
    Value::String(format!("\"{}", "a".repeat(plain_bytes)))
}

fn evaluate(source: &str, value: Value) -> Result<Value, String> {
    evaluate_context(source, json!({"input": value}))
}

fn evaluate_context(source: &str, context: Value) -> Result<Value, String> {
    let expression = parse(source)?;
    let program = Program::compile(&expression)?;
    program.evaluate(&context)
}

fn hundred_kib_string() -> Value {
    Value::String("a".repeat(100 * 1024))
}

#[test]
fn default_fallback_accepts_exact_escaped_json_payload() {
    let value = escaped_value(0);
    assert_eq!(
        serde_json::to_vec(&value).map(|bytes| bytes.len()).unwrap(),
        MAX_PAYLOAD_BYTES
    );

    assert_eq!(
        evaluate_context(
            "default(input.missing, input.value)",
            json!({"input": {"value": value.clone()}}),
        ),
        Ok(value)
    );
}

#[test]
fn default_fallback_rejects_one_escaped_json_byte_over_limit() {
    let value = escaped_value(1);
    assert_eq!(
        serde_json::to_vec(&value).map(|bytes| bytes.len()).unwrap(),
        MAX_PAYLOAD_BYTES + 1
    );

    assert!(
        evaluate_context(
            "default(input.missing, input.value)",
            json!({"input": {"value": value}}),
        )
        .is_err()
    );
}

#[test]
fn default_first_value_accepts_exact_escaped_json_payload() {
    let value = escaped_value(0);
    assert_eq!(
        serde_json::to_vec(&value).map(|bytes| bytes.len()).unwrap(),
        MAX_PAYLOAD_BYTES
    );

    assert_eq!(
        evaluate_context(
            "default(input.value, input.fallback)",
            json!({"input": {"value": value.clone()}}),
        ),
        Ok(value)
    );
}

#[test]
fn default_first_value_rejects_one_escaped_json_byte_over_limit() {
    let value = escaped_value(1);
    assert_eq!(
        serde_json::to_vec(&value).map(|bytes| bytes.len()).unwrap(),
        MAX_PAYLOAD_BYTES + 1
    );

    assert!(
        evaluate_context(
            "default(input.value, input.fallback)",
            json!({"input": {"value": value}}),
        )
        .is_err()
    );
}

#[test]
fn list_of_three_hundred_kib_values_rejects_encoded_intermediate() {
    let value = hundred_kib_string();
    let encoded = serde_json::to_vec(&json!([value.clone(), value.clone(), value.clone()]))
        .map(|bytes| bytes.len());

    assert!(encoded.is_ok_and(|bytes| bytes > MAX_PAYLOAD_BYTES));
    assert!(evaluate("[input, input, input]", value).is_err());
}

#[test]
fn object_of_three_hundred_kib_values_rejects_encoded_intermediate() {
    let value = hundred_kib_string();
    let encoded =
        serde_json::to_vec(&json!({"a": value.clone(), "b": value.clone(), "c": value.clone()}))
            .map(|bytes| bytes.len());

    assert!(encoded.is_ok_and(|bytes| bytes > MAX_PAYLOAD_BYTES));
    assert!(evaluate("{a: input, b: input, c: input}", value).is_err());
}

#[test]
fn selected_field_of_large_context_remains_valid() {
    let large = hundred_kib_string();
    let context =
        json!({"input": {"target": "ok", "a": large.clone(), "b": large.clone(), "c": large}});

    assert_eq!(evaluate_context("input.target", context), Ok(json!("ok")));
}

#[test]
fn empty_input_remains_valid() {
    assert_eq!(evaluate("input", json!("")), Ok(json!("")));
}

#[test]
fn lazy_branch_skips_oversized_intermediate() {
    let large = hundred_kib_string();
    let context = json!({"input": large});

    assert_eq!(
        evaluate_context("false && [input, input, input]", context),
        Ok(json!(false))
    );
}
