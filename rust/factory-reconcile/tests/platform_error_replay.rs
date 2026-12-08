//! Replays `fixtures/platform_error_capture.jsonl`, captured from the installed JS exports under Node 24.14.0.

use factory_reconcile::platform_error::{
    JavaScriptDetail, JavaScriptOptionalNumber, MastraConnectError, NonErrorThrownValue,
    PlatformError, platform_error_message, platform_error_status, platform_retry_delay_ms,
};
use serde_json::{Value, json};
use std::error::Error;

const FIXTURE: &str = include_str!("fixtures/platform_error_capture.jsonl");
type TestResult = Result<(), Box<dyn Error>>;

fn field<'a>(value: &'a Value, name: &str) -> Result<&'a Value, Box<dyn Error>> {
    value
        .get(name)
        .ok_or_else(|| format!("missing field {name}").into())
}

fn string_field(value: &Value, name: &str) -> Result<String, Box<dyn Error>> {
    field(value, name)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("field {name} is not a string").into())
}

fn number(value: &Value) -> Result<f64, Box<dyn Error>> {
    let kind = field(value, "kind")?
        .as_str()
        .ok_or("number kind is not a string")?;
    match kind {
        "number" => field(value, "value")?
            .as_f64()
            .ok_or_else(|| "number value is invalid".into()),
        "nan" => Ok(f64::NAN),
        "positive-infinity" => Ok(f64::INFINITY),
        "negative-infinity" => Ok(f64::NEG_INFINITY),
        "negative-zero" => Ok(-0.0),
        _ => Err(format!("unknown number kind {kind}").into()),
    }
}

fn optional_number(value: &Value) -> Result<JavaScriptOptionalNumber, Box<dyn Error>> {
    let state = field(value, "state")?
        .as_str()
        .ok_or("optional number state is not a string")?;
    match state {
        "undefined" => Ok(JavaScriptOptionalNumber::Undefined),
        "null" => Ok(JavaScriptOptionalNumber::Null),
        "number" => Ok(JavaScriptOptionalNumber::Number(number(field(
            value, "value",
        )?)?)),
        _ => Err(format!("unknown optional number state {state}").into()),
    }
}

fn detail(value: &Value) -> Result<JavaScriptDetail, Box<dyn Error>> {
    let state = field(value, "state")?
        .as_str()
        .ok_or("detail state is not a string")?;
    match state {
        "undefined" => Ok(JavaScriptDetail::Undefined),
        "null" => Ok(JavaScriptDetail::Null),
        "string" => Ok(JavaScriptDetail::Text(string_field(value, "value")?)),
        _ => Err(format!("unknown detail state {state}").into()),
    }
}

fn thrown_value(value: &Value) -> Result<NonErrorThrownValue, Box<dyn Error>> {
    let kind = field(value, "kind")?
        .as_str()
        .ok_or("thrown value kind is not a string")?;
    match kind {
        "undefined" => Ok(NonErrorThrownValue::Undefined),
        "null" => Ok(NonErrorThrownValue::Null),
        "boolean" => field(value, "value")?
            .as_bool()
            .map(NonErrorThrownValue::Boolean)
            .ok_or_else(|| "boolean value is invalid".into()),
        "number" => Ok(NonErrorThrownValue::Number(number(field(value, "value")?)?)),
        "string" => Ok(NonErrorThrownValue::String(string_field(value, "value")?)),
        "bigint" => Ok(NonErrorThrownValue::BigInt(string_field(value, "decimal")?)),
        "symbol" => match field(value, "description")? {
            Value::Null => Ok(NonErrorThrownValue::Symbol(None)),
            Value::String(description) => {
                Ok(NonErrorThrownValue::Symbol(Some(description.clone())))
            }
            _ => Err("symbol description is neither a string nor null".into()),
        },
        "plain-object" => Ok(NonErrorThrownValue::PlainObject),
        "string-coercion" => Ok(NonErrorThrownValue::StringCoercion(string_field(
            value, "value",
        )?)),
        _ => Err(format!("unknown thrown value kind {kind}").into()),
    }
}

fn platform_error(value: &Value) -> Result<PlatformError, Box<dyn Error>> {
    let kind = field(value, "kind")?
        .as_str()
        .ok_or("platform error kind is not a string")?;
    match kind {
        "connect" => Ok(PlatformError::Connect(MastraConnectError::new(
            optional_number(field(value, "status")?)?,
            detail(field(value, "detail")?)?,
            string_field(value, "message")?,
            optional_number(field(value, "retryAfterMs")?)?,
        ))),
        "error" => Ok(PlatformError::Error {
            message: string_field(value, "message")?,
        }),
        "thrown" => Ok(PlatformError::Thrown(thrown_value(field(value, "value")?)?)),
        _ => Err(format!("unknown platform error kind {kind}").into()),
    }
}

fn same_number(actual: f64, expected: f64) -> bool {
    (actual.is_nan() && expected.is_nan()) || actual.to_bits() == expected.to_bits()
}

fn same_optional_number(
    actual: JavaScriptOptionalNumber,
    expected: JavaScriptOptionalNumber,
) -> bool {
    match (actual, expected) {
        (JavaScriptOptionalNumber::Undefined, JavaScriptOptionalNumber::Undefined)
        | (JavaScriptOptionalNumber::Null, JavaScriptOptionalNumber::Null) => true,
        (JavaScriptOptionalNumber::Number(actual), JavaScriptOptionalNumber::Number(expected)) => {
            same_number(actual, expected)
        }
        _ => false,
    }
}

#[test]
fn platform_error_helpers_match_installed_js_capture_in_call_order() -> TestResult {
    let mut checked = 0_usize;
    for line in FIXTURE.lines().filter(|line| !line.is_empty()) {
        let row: Value = serde_json::from_str(line)?;
        let input = field(&row, "input")?;
        let error = platform_error(input)?;
        let fallback_ms = number(field(input, "fallback")?)?;
        let mut order = Vec::with_capacity(3);

        let status = platform_error_status(&error);
        order.push("status");
        let message = platform_error_message(&error);
        order.push("message");
        let retry_delay_ms = platform_retry_delay_ms(&error, fallback_ms);
        order.push("retryDelayMs");

        let output = field(&row, "output")?;
        let name = string_field(&row, "name")?;
        let expected_status = optional_number(field(output, "status")?)?;
        assert!(
            same_optional_number(status, expected_status),
            "status mismatch in captured case {name}"
        );
        let expected_message = string_field(output, "message")?;
        assert_eq!(
            message.as_ref(),
            expected_message,
            "message mismatch in captured case {name}"
        );
        let expected_retry_delay = number(field(output, "retryDelayMs")?)?;
        assert!(
            same_number(retry_delay_ms, expected_retry_delay),
            "retry delay mismatch in captured case {name}"
        );
        let expected_order = field(output, "order")?;
        let actual_order = json!(order);
        assert_eq!(
            &actual_order, expected_order,
            "call order mismatch in captured case {name}"
        );
        checked += 1;
    }
    assert_eq!(checked, 34, "captured fixture row count");
    Ok(())
}
