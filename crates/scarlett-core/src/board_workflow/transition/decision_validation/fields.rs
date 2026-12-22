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

pub(super) fn board_identifier(value: Option<&Value>, label: &str) -> Result<String> {
    match value {
        Some(Value::String(s)) if utf16_len(s) <= 128 && super::patterns::is_identifier(s) => {
            Ok(s.clone())
        }
        _ => fail(format!("{label} is invalid.")),
    }
}

pub(super) fn enum_value(value: Option<&Value>, allowed: &[&str], label: &str) -> Result<String> {
    match value {
        Some(Value::String(s)) if allowed.contains(&s.as_str()) => Ok(s.clone()),
        _ => fail(format!("{label} is invalid.")),
    }
}

pub(super) fn optional_enum(
    value: Option<&Value>,
    allowed: &[&str],
    label: &str,
) -> Result<Option<String>> {
    value
        .map(|v| enum_value(Some(v), allowed, label))
        .transpose()
}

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

pub(super) fn is_integer_in(value: &Value, lo: f64, hi: f64) -> bool {
    matches!(value, Value::Number(n) if n.as_f64().is_some_and(|x| x.fract() == 0.0 && (lo..=hi).contains(&x)))
}

pub(super) fn put(out: &mut Map<String, Value>, key: &str, value: impl Into<Value>) {
    out.insert(key.to_owned(), value.into());
}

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

pub(super) fn idempotency_key(map: &Map<String, Value>) -> Result<String> {
    bounded(
        map.get("idempotencyKey"),
        "Factory decision idempotencyKey",
        256,
        None,
    )
}
