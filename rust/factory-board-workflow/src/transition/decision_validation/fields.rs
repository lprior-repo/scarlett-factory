//! Field-level checks shared by every decision shape. Each mirrors one `validation.js` helper,
//! including its message text. `None` stands for a JavaScript `undefined` field.

use serde_json::{Map, Value};

use super::ValidationFailure;
use super::js::{js_trim, utf16_len};

pub(super) type Result<T, E = ValidationFailure> = std::result::Result<T, E>;
pub(super) type Pattern = fn(&str) -> bool;

pub(super) fn fail<T>(message: impl Into<String>) -> Result<T> {
    Err(ValidationFailure {
        message: message.into(),
    })
}

/// `isPlainObject` for a decoded JSON value: only objects qualify.
pub(super) fn object<'a>(value: &'a Value, message: &str) -> Result<&'a Map<String, Value>> {
    match value {
        Value::Object(map) => Ok(map),
        _ => fail(message),
    }
}

pub(super) fn exact_keys(map: &Map<String, Value>, allowed: &[&str], label: &str) -> Result<()> {
    if map.keys().any(|key| !allowed.contains(&key.as_str())) {
        return fail(format!("{label} contains an unsupported field."));
    }
    Ok(())
}

/// `boundedString`: a trimmed, non-empty, length-bounded string that matches `pattern`.
pub(super) fn bounded(
    value: Option<&Value>,
    label: &str,
    max: usize,
    pattern: Option<Pattern>,
) -> Result<String> {
    let Some(Value::String(raw)) = value else {
        return fail(format!("{label} must be a string."));
    };
    check_bounded(raw, label, max, pattern)
}

/// `boundedString` on an already-decoded string.
pub(super) fn check_bounded(
    raw: &str,
    label: &str,
    max: usize,
    pattern: Option<Pattern>,
) -> Result<String> {
    let trimmed = js_trim(raw);
    if trimmed.is_empty() || utf16_len(trimmed) > max || pattern.is_some_and(|p| !p(trimmed)) {
        return fail(format!("{label} is invalid."));
    }
    Ok(trimmed.to_owned())
}

/// `value === undefined ? undefined : boundedString(value, ...)`.
pub(super) fn optional_bounded(
    value: Option<&Value>,
    label: &str,
    max: usize,
    pattern: Option<Pattern>,
) -> Result<Option<String>> {
    value
        .map(|v| bounded(Some(v), label, max, pattern))
        .transpose()
}

/// `isBoardIdentifier`: untrimmed, at most 128 UTF-16 units, `^[a-z0-9][a-z0-9_-]*$`.
pub(super) fn board_identifier(value: Option<&Value>, label: &str) -> Result<String> {
    match value {
        Some(Value::String(s)) if utf16_len(s) <= 128 && super::patterns::is_identifier(s) => {
            Ok(s.clone())
        }
        _ => fail(format!("{label} is invalid.")),
    }
}

/// `enumValue`: a string that is one of `allowed`.
pub(super) fn enum_value(value: Option<&Value>, allowed: &[&str], label: &str) -> Result<String> {
    match value {
        Some(Value::String(s)) if allowed.contains(&s.as_str()) => Ok(s.clone()),
        _ => fail(format!("{label} is invalid.")),
    }
}

/// An optional `enumValue`: absent stays absent, present must be one of `allowed`.
pub(super) fn optional_enum(
    value: Option<&Value>,
    allowed: &[&str],
    label: &str,
) -> Result<Option<String>> {
    value
        .map(|v| enum_value(Some(v), allowed, label))
        .transpose()
}

/// `value === undefined ? undefined : value`, rejecting anything but a boolean.
pub(super) fn optional_bool(value: Option<&Value>, message: &str) -> Result<Option<bool>> {
    match value {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => fail(message),
    }
}

pub(super) fn required_bool(value: Option<&Value>, message: &str) -> Result<bool> {
    optional_bool(value, message)?.map_or_else(|| fail(message), Ok)
}

/// `Number.isInteger(x) && lo <= x <= hi` for a JSON number.
pub(super) fn is_integer_in(value: &Value, lo: f64, hi: f64) -> bool {
    matches!(value, Value::Number(n) if n.as_f64().is_some_and(|x| x.fract() == 0.0 && (lo..=hi).contains(&x)))
}

pub(super) fn put(out: &mut Map<String, Value>, key: &str, value: impl Into<Value>) {
    out.insert(key.to_owned(), value.into());
}

/// Inserts `value` under `key` only when present.
pub(super) fn put_opt(out: &mut Map<String, Value>, key: &str, value: Option<impl Into<Value>>) {
    if let Some(value) = value {
        put(out, key, value);
    }
}

pub(super) fn with_type(kind: &str) -> Map<String, Value> {
    let mut out = Map::new();
    put(&mut out, "type", kind);
    out
}

/// `commonCommitFields`: the `idempotencyKey` shared by every committing decision.
pub(super) fn idempotency_key(map: &Map<String, Value>) -> Result<String> {
    bounded(
        map.get("idempotencyKey"),
        "Factory decision idempotencyKey",
        256,
        None,
    )
}
