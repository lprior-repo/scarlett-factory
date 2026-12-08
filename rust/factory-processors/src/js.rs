//! The JavaScript value semantics the dist processors depend on, applied to JSON state:
//! template-literal `ToString`, `JSON.stringify` (with V8's own-key order), truthiness, and the
//! preconditions under which the original throws (a property read on `undefined`, a string
//! method on a non-string).

use serde_json::{Map, Value};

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

/// `Number.prototype.toString()` for a double.
pub fn number_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_owned();
    }
    if x == 0.0 {
        return "0".to_owned();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let sign = if x < 0.0 { "-" } else { "" };
    // `{:e}` without precision is the shortest round-trip form, which is what ECMAScript requires.
    let scientific = format!("{:e}", x.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i64;
    let n = exponent.parse::<i64>().unwrap_or(0) + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(n as usize);
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let sign_e = if n - 1 < 0 { "-" } else { "+" };
        let magnitude = (n - 1).abs();
        if k == 1 {
            format!("{digits}e{sign_e}{magnitude}")
        } else {
            let (lead, rest) = digits.split_at(1);
            format!("{lead}.{rest}e{sign_e}{magnitude}")
        }
    };
    format!("{sign}{body}")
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

/// Truthiness: `undefined`, `null`, `false`, `0` and `""` are false; everything else is true.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|x| x != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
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
