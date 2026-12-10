//! JavaScript value semantics needed to mirror `settings.ts` exactly:
//! object spread, `Object.entries`, truthiness, `String#trim`, integer checks.

use serde_json::{Map, Value};

/// A JSON object whose key order matches JavaScript insertion order.
pub type Obj = Map<String, Value>;

/// `typeof v === "object" && v !== null`, which includes arrays.
pub fn is_object_like(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Object(_) | Value::Array(_)))
}

/// Property read `v.key`. Only plain objects own named properties in JSON.
pub fn field<'a>(v: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    match v {
        Some(Value::Object(map)) => map.get(key),
        _ => None,
    }
}

/// `Object.entries(v)`: object members, array indices, or string characters.
pub fn entries(v: &Value) -> Vec<(String, Value)> {
    match v {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v.clone()))
            .collect(),
        Value::String(s) => s
            .chars()
            .enumerate()
            .map(|(i, c)| (i.to_string(), Value::String(c.to_string())))
            .collect(),
        _ => Vec::new(),
    }
}

/// `{ ...src }` applied on top of `out`: later keys overwrite in place.
pub fn spread_into(out: &mut Obj, src: Option<&Value>) {
    if let Some(src) = src {
        for (k, v) in entries(src) {
            out.insert(k, v);
        }
    }
}

/// `{ ...src }` as a fresh object.
pub fn spread(src: Option<&Value>) -> Obj {
    let mut out = Obj::new();
    spread_into(&mut out, src);
    out
}

/// JavaScript truthiness of an optional JSON value.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `typeof v === "number" && Number.isFinite(v)`.
pub fn finite_number(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        _ => None,
    }
}

/// `Number.isInteger(v)` for a JSON number, as i64.
pub fn js_integer(v: Option<&Value>) -> Option<i64> {
    let f = finite_number(v)?;
    (f.fract() == 0.0).then_some(f as i64)
}

/// The `String#trim` whitespace set (includes U+FEFF, unlike Rust's `str::trim`).
pub fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

pub fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_whitespace)
}

/// `typeof v === "string" ? v.trim() : undefined`, kept only when non-empty.
pub fn trimmed_nonempty(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(s)) if !js_trim(s).is_empty() => Some(js_trim(s).to_string()),
        _ => None,
    }
}

/// `typeof v === "string"` value, unchanged.
pub fn string_value(v: Option<&Value>) -> Option<&str> {
    match v {
        Some(Value::String(s)) => Some(s),
        _ => None,
    }
}

/// `String(v)` for the JSON values that can appear as pack names.
pub fn js_to_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".to_string(),
        Some(Value::Null) => "null".to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_to_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_string(),
    }
}
