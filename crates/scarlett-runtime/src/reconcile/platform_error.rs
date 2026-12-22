use crate::github::js::js_number_string;
use std::borrow::Cow;

#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JavaScriptOptionalNumber {
    Undefined,
    Null,
    Number(f64),
}

#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JavaScriptDetail {
    Undefined,
    Null,
    Text(String),
}

#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub struct ScarlettConnectError {
    pub status: JavaScriptOptionalNumber,
    pub detail: JavaScriptDetail,
    pub message: String,
    pub retry_after_ms: JavaScriptOptionalNumber,
}

impl ScarlettConnectError {
    #[must_use]
    pub fn new(
        status: JavaScriptOptionalNumber,
        detail: JavaScriptDetail,
        message: impl Into<String>,
        retry_after_ms: JavaScriptOptionalNumber,
    ) -> Self {
        Self {
            status,
            detail,
            message: message.into(),
            retry_after_ms,
        }
    }
}

#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum NonErrorThrownValue {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    String(String),
    BigInt(String),
    Symbol(Option<String>),
    PlainObject,
    StringCoercion(String),
}

#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformError {
    Connect(ScarlettConnectError),
    Error { message: String },
    Thrown(NonErrorThrownValue),
}

#[must_use]
pub fn platform_error_status(error: &PlatformError) -> JavaScriptOptionalNumber {
    match error {
        PlatformError::Connect(connect) => connect.status,
        PlatformError::Error { .. } | PlatformError::Thrown(_) => {
            JavaScriptOptionalNumber::Undefined
        }
    }
}

#[must_use]
pub fn platform_error_message(error: &PlatformError) -> Cow<'_, str> {
    match error {
        PlatformError::Connect(connect) => match &connect.detail {
            JavaScriptDetail::Undefined | JavaScriptDetail::Null => Cow::Borrowed(&connect.message),
            JavaScriptDetail::Text(detail) => Cow::Borrowed(detail),
        },
        PlatformError::Error { message } => Cow::Borrowed(message),
        PlatformError::Thrown(value) => thrown_value_message(value),
    }
}

#[must_use]
pub fn platform_retry_delay_ms(error: &PlatformError, fallback_ms: f64) -> f64 {
    match error {
        PlatformError::Connect(connect)
            if connect.status == JavaScriptOptionalNumber::Number(429.0) =>
        {
            match connect.retry_after_ms {
                JavaScriptOptionalNumber::Undefined => fallback_ms,
                JavaScriptOptionalNumber::Null => js_max(fallback_ms, 0.0),
                JavaScriptOptionalNumber::Number(retry_after_ms) => {
                    js_max(fallback_ms, retry_after_ms)
                }
            }
        }
        PlatformError::Connect(_) | PlatformError::Error { .. } | PlatformError::Thrown(_) => {
            fallback_ms
        }
    }
}

fn thrown_value_message(value: &NonErrorThrownValue) -> Cow<'_, str> {
    match value {
        NonErrorThrownValue::Undefined => Cow::Borrowed("undefined"),
        NonErrorThrownValue::Null => Cow::Borrowed("null"),
        NonErrorThrownValue::Boolean(true) => Cow::Borrowed("true"),
        NonErrorThrownValue::Boolean(false) => Cow::Borrowed("false"),
        NonErrorThrownValue::Number(number) => match *number {
            n if n.is_nan() => Cow::Borrowed("NaN"),
            f64::INFINITY => Cow::Borrowed("Infinity"),
            f64::NEG_INFINITY => Cow::Borrowed("-Infinity"),
            0.0 => Cow::Borrowed("0"),
            n => Cow::Owned(js_number_string(n)),
        },
        NonErrorThrownValue::String(value) | NonErrorThrownValue::BigInt(value) => {
            Cow::Borrowed(value)
        }
        NonErrorThrownValue::Symbol(Some(description)) => {
            Cow::Owned(format!("Symbol({description})"))
        }
        NonErrorThrownValue::Symbol(None) => Cow::Borrowed("Symbol()"),
        NonErrorThrownValue::PlainObject => Cow::Borrowed("[object Object]"),
        NonErrorThrownValue::StringCoercion(value) => Cow::Borrowed(value),
    }
}

fn js_max(first: f64, second: f64) -> f64 {
    if first.is_nan() || second.is_nan() {
        return f64::NAN;
    }
    if first == 0.0 && second == 0.0 {
        return if first.is_sign_positive() || second.is_sign_positive() {
            0.0
        } else {
            -0.0
        };
    }
    if first > second { first } else { second }
}
