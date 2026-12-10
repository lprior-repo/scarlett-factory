//! The TypeErrors the original's JavaScript throws when a stored card holds a value of the wrong
//! shape, and the reads that raise them. Each message is V8's wording, which is the 500 body.
//!
//! A value is `Option<&Value>`: `None` is JavaScript `undefined` (an absent key), `Some(Null)` is
//! `null`. The two throw different messages, so the distinction is kept.

use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub(super) enum JsFault {
    #[error("Cannot read properties of null (reading '{0}')")]
    NullProperty(&'static str),
    #[error("Cannot read properties of undefined (reading '{0}')")]
    UndefinedProperty(&'static str),
    #[error("Cannot convert undefined or null to object")]
    NullToObject,
    #[error("{0} is not iterable")]
    NotIterable(&'static str),
    #[error("{0} is not a function")]
    NotAFunction(&'static str),
}

/// `value.prop`. Only `null` and `undefined` throw; a primitive or an array has no such field, so
/// the read yields `undefined`.
pub(super) fn field<'a>(
    value: Option<&'a Value>,
    prop: &'static str,
) -> Result<Option<&'a Value>, JsFault> {
    match value {
        None => Err(JsFault::UndefinedProperty(prop)),
        Some(Value::Null) => Err(JsFault::NullProperty(prop)),
        Some(Value::Object(map)) => Ok(map.get(prop)),
        Some(_) => Ok(None),
    }
}

/// `Object.values(value)`. A string yields one-character strings, whose field reads are all
/// `undefined`, so they contribute nothing and an empty list stands in for them.
pub(super) fn values_of(value: Option<&Value>) -> Result<Vec<&Value>, JsFault> {
    match value {
        None | Some(Value::Null) => Err(JsFault::NullToObject),
        Some(Value::Object(map)) => Ok(map.values().collect()),
        Some(Value::Array(items)) => Ok(items.iter().collect()),
        Some(_) => Ok(Vec::new()),
    }
}

/// `Object.keys(value).length`. A string counts its UTF-16 units; other primitives have none.
pub(super) fn keys_len(value: Option<&Value>) -> Result<usize, JsFault> {
    match value {
        None | Some(Value::Null) => Err(JsFault::NullToObject),
        Some(Value::Object(map)) => Ok(map.len()),
        Some(Value::Array(items)) => Ok(items.len()),
        Some(Value::String(text)) => Ok(text.encode_utf16().count()),
        Some(_) => Ok(0),
    }
}

/// The items of `for (const item of value)`, where `expr` names the iterated expression. Only an
/// array iterates; a string yields one-character strings, which contribute nothing, as with
/// [`values_of`].
pub(super) fn iterate<'a>(
    value: Option<&'a Value>,
    expr: &'static str,
) -> Result<&'a [Value], JsFault> {
    match value {
        Some(Value::Array(items)) => Ok(items),
        Some(Value::String(_)) => Ok(&[]),
        _ => Err(JsFault::NotIterable(expr)),
    }
}

/// `stages.includes("done")`. An array tests membership and a string tests for the substring; any
/// other value throws on the read of `includes` or is not callable.
pub(super) fn includes_done(stages: Option<&Value>) -> Result<bool, JsFault> {
    match stages {
        Some(Value::Array(items)) => Ok(items.iter().any(|stage| stage.as_str() == Some("done"))),
        Some(Value::String(text)) => Ok(text.contains("done")),
        None => Err(JsFault::UndefinedProperty("includes")),
        Some(Value::Null) => Err(JsFault::NullProperty("includes")),
        Some(_) => Err(JsFault::NotAFunction("card.stages.includes")),
    }
}
