//! Pure equivalents of the platform error helpers in `integrations/platform/platform-connect.js`.

use factory_github::js::js_number_string;
use std::borrow::Cow;

/// Represents a JavaScript optional numeric property without merging `null` and `undefined`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JavaScriptOptionalNumber {
    /// The property is absent or has value `undefined`.
    Undefined,
    /// The property is explicitly `null`.
    Null,
    /// The property has a JavaScript number value.
    Number(f64),
}

/// Represents the nullable detail string on a `MastraConnectError`.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JavaScriptDetail {
    /// The property is absent or has value `undefined`.
    Undefined,
    /// The property is explicitly `null`.
    Null,
    /// The property has a string value, including the empty string.
    Text(String),
}

/// The fields observed on an actual `MastraConnectError` instance.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub struct MastraConnectError {
    /// The HTTP status, including distinct `undefined` and `null` states.
    pub status: JavaScriptOptionalNumber,
    /// The optional error detail, preserving `null` and empty strings.
    pub detail: JavaScriptDetail,
    /// The `Error.message` value.
    pub message: String,
    /// The optional retry delay, preserving `undefined` and `null`.
    pub retry_after_ms: JavaScriptOptionalNumber,
}

impl MastraConnectError {
    /// Builds a typed representation of a platform Connect error.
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

/// A non-`Error` JavaScript value that may have been thrown.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum NonErrorThrownValue {
    /// A JavaScript `undefined` value.
    Undefined,
    /// A JavaScript `null` value.
    Null,
    /// A JavaScript boolean.
    Boolean(bool),
    /// A JavaScript number.
    Number(f64),
    /// A JavaScript string.
    String(String),
    /// A JavaScript bigint in its canonical decimal form.
    BigInt(String),
    /// A JavaScript symbol description; `None` represents `Symbol()`.
    Symbol(Option<String>),
    /// A plain object with the standard `Object.prototype.toString` result.
    PlainObject,
    /// The result of `String(value)` for a runtime-specific object or array.
    StringCoercion(String),
}

/// The JavaScript error categories relevant to the platform helper functions.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformError {
    /// A `MastraConnectError` instance, including subclasses.
    Connect(MastraConnectError),
    /// A regular JavaScript `Error` instance other than `MastraConnectError`.
    Error { message: String },
    /// A thrown value that is not an `Error` instance.
    Thrown(NonErrorThrownValue),
}

/// Returns the Connect error's status, or JavaScript `undefined` for other values.
#[must_use]
pub fn platform_error_status(error: &PlatformError) -> JavaScriptOptionalNumber {
    match error {
        PlatformError::Connect(connect) => connect.status,
        PlatformError::Error { .. } | PlatformError::Thrown(_) => {
            JavaScriptOptionalNumber::Undefined
        }
    }
}

/// Returns Connect detail unless it is `null` or `undefined`, otherwise the error message.
///
/// Non-error thrown values follow JavaScript's `String(value)` conversion. For objects or arrays
/// whose conversion depends on their runtime implementation, use `StringCoercion` with the
/// conversion result captured at the boundary.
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

/// Returns the fallback delay except for a Connect 429 with a defined retry delay.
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
