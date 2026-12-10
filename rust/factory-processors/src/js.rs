//! JavaScript value semantics needed to mirror the dist processors on arbitrary stored JSON.
//!
//! The dist reads stored records without validation, so a malformed item flows through
//! property access, template-literal coercion and `length` exactly as it does in JS.
//! `None` stands for `undefined`; `Value::Null` is `null`.
//!
//! The JavaScript value semantics the dist processors depend on, applied to JSON state:
//! template-literal `ToString`, `JSON.stringify` (with V8's own-key order), truthiness, and the
//! preconditions under which the original throws (a property read on `undefined`, a string
//! method on a non-string).

use serde_json::{Map, Value};

/// A JS `TypeError` raised by the dist code path (property read on null or undefined).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeError(pub &'static str);

/// The error every nullish property read raises.
pub const NULLISH_READ: TypeError = TypeError("Cannot read properties of nullish value");

/// Property read `value.key`. Throws on `null` and `undefined`, as JS does.
///
/// Only the keys the processors read are meaningful here; `length` goes through
/// [`length_prefixed`] and array elements are never addressed by these keys.
pub fn prop<'a>(value: Option<&'a Value>, key: &str) -> Result<Option<&'a Value>, TypeError> {
    match value {
        None | Some(Value::Null) => Err(NULLISH_READ),
        Some(Value::Object(map)) => Ok(map.get(key)),
        Some(_) => Ok(None),
    }
}

/// Optional-chaining read `value?.key`: a nullish base yields `undefined`, never a throw.
pub fn opt_prop<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => map.get(key),
        Some(_) => None,
    }
}

/// `${value.length}`: strings count UTF-16 units, arrays their items, anything else reads
/// its own `length` property (a stored object may carry one).
pub fn js_length(value: Option<&Value>) -> Result<String, TypeError> {
    Ok(match value {
        Some(Value::String(text)) => text.encode_utf16().count().to_string(),
        Some(Value::Array(items)) => items.len().to_string(),
        _ => to_js_string(prop(value, "length")?),
    })
}

/// `${value}` template-literal coercion, including the `Array.prototype.join` rules.
pub fn to_js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number_to_string(number.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => to_js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// `${value.length}:${value}`, the length-prefixed field both cache keys use.
pub fn length_prefixed(value: Option<&Value>) -> Result<String, TypeError> {
    Ok(format!("{}:{}", js_length(value)?, to_js_string(value)))
}

/// Truthiness as JS `Boolean(value)`.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// Strict equality `===` on stored JSON. Arrays and objects compare by reference in JS, and
/// two parsed JSON nodes are never the same reference, so they are never equal here.
pub fn strict_eq(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(Value::Array(_) | Value::Object(_)), _)
        | (_, Some(Value::Array(_) | Value::Object(_))) => false,
        (Some(Value::Number(a)), Some(Value::Number(b))) => a.as_f64() == b.as_f64(),
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// JS `Number.prototype.toString()` for finite values, shortest round-trip digits.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value == 0.0 {
        return "0".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let sci = format!("{:e}", value.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let point = exp + 1;
    let k = digits.len() as i32;
    let body = if k <= point && point <= 21 {
        format!("{digits}{}", "0".repeat((point - k) as usize))
    } else if 0 < point && point <= 21 {
        format!(
            "{}.{}",
            &digits[..point as usize],
            &digits[point as usize..]
        )
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat((-point) as usize))
    } else {
        let e = point - 1;
        let sign_e = if e < 0 { "-" } else { "+" };
        let frac = if k > 1 {
            format!(".{}", &digits[1..])
        } else {
            String::new()
        };
        format!("{}{frac}e{sign_e}{}", &digits[..1], e.abs())
    };
    format!("{sign}{body}")
}

/// A JavaScript exception the dist would throw (a `TypeError` from reading a property of
/// `undefined`, or from calling a string method on a non-string).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thrown;

/// `String(value)`, as a template literal converts it. `None` is `undefined`.
///
/// An object with an own `toString` key throws. The dist's `ToPrimitive` skips the
/// non-callable own `toString` (JSON carries no functions), then tries the inherited `valueOf`,
/// which returns the object itself, so no primitive results.
pub fn to_string(value: Option<&Value>) -> Result<String, Thrown> {
    Ok(match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number_to_string(number.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(text)) => text.clone(),
        // Array.prototype.toString joins with ",", reading null and undefined as "".
        Some(Value::Array(items)) => {
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(match item {
                    Value::Null => String::new(),
                    other => to_string(Some(other))?,
                });
            }
            parts.join(",")
        }
        Some(Value::Object(map)) => {
            if map.contains_key("toString") {
                return Err(Thrown);
            }
            "[object Object]".to_owned()
        }
    })
}

/// `JSON.stringify(value)` for JSON-representable values.
pub fn json_stringify(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

/// `JSON.stringify(object)` without cloning the object.
pub fn json_stringify_map(map: &Map<String, Value>) -> String {
    let mut out = String::new();
    write_json_object(map, &mut out);
    out
}

fn write_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            out.push_str(&number_to_string(number.as_f64().unwrap_or(f64::NAN)));
        }
        Value::String(text) => write_json_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => write_json_object(map, out),
    }
}

/// Own keys in V8 order: canonical array indices ascending, then the rest in insertion order.
fn write_json_object(map: &Map<String, Value>, out: &mut String) {
    let mut indexed: Vec<(u32, &String)> = Vec::new();
    let mut named: Vec<&String> = Vec::new();
    for key in map.keys() {
        match array_index(key) {
            Some(index) => indexed.push((index, key)),
            None => named.push(key),
        }
    }
    indexed.sort_by_key(|(index, _)| *index);
    out.push('{');
    let keys = indexed.into_iter().map(|(_, key)| key).chain(named);
    for (position, key) in keys.enumerate() {
        if position > 0 {
            out.push(',');
        }
        write_json_string(key, out);
        out.push(':');
        if let Some(item) = map.get(key) {
            write_json(item, out);
        }
    }
    out.push('}');
}

/// A canonical array index (`"0"`, `"17"`, never `"01"`), below 2^32 - 1.
fn array_index(key: &str) -> Option<u32> {
    let index: u32 = key.parse().ok()?;
    (index != u32::MAX && index.to_string() == key).then_some(index)
}

fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A value that must be a string for `String.prototype` methods (or `escapeText`) to succeed;
/// anything else throws.
pub fn string_arg(value: Option<&Value>) -> Result<&str, Thrown> {
    match value {
        Some(Value::String(text)) => Ok(text),
        _ => Err(Thrown),
    }
}

/// A value that must be a plain object for a property read on it to succeed on a non-nullish
/// entry; any other entry throws when its properties are read.
pub fn object_arg(value: &Value) -> Result<&Map<String, Value>, Thrown> {
    value.as_object().ok_or(Thrown)
}

/// A value that must be an array for `.map` to succeed.
pub fn array_arg(value: Option<&Value>) -> Result<&Vec<Value>, Thrown> {
    match value {
        Some(Value::Array(items)) => Ok(items),
        _ => Err(Thrown),
    }
}