//! The JavaScript coercions the observe-side helpers apply to recorded JSON values: truthiness,
//! `ToNumber`, and the `parts.length` / `parts[j]` access of `for (j = parts.length - 1; j >= 0; j--)`.
//! A `TypeError` in the dist becomes [`JsTypeError`]; the caller propagates it as a failed `activate`.

use serde_json::{Map, Value};

/// A JavaScript `TypeError` raised while coercing a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsTypeError;

impl std::fmt::Display for JsTypeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TypeError")
    }
}

impl std::error::Error for JsTypeError {}

/// `!!value` for a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// `ToNumber` for a JSON value. An object with an own `toString` throws, since `ToPrimitive`
/// finds no callable method; otherwise an object is `"[object Object]"` and `NaN`.
pub fn to_number(value: &Value) -> Result<f64, JsTypeError> {
    match value {
        Value::Null => Ok(0.0),
        Value::Bool(flag) => Ok(if *flag { 1.0 } else { 0.0 }),
        Value::Number(number) => Ok(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => Ok(string_to_number(text)),
        Value::Array(items) => Ok(string_to_number(&array_to_string(items)?)),
        Value::Object(map) => object_to_primitive(map).map(|_| f64::NAN),
    }
}

/// `Array.prototype.join(",")`, with `ToString` applied to each element.
fn array_to_string(items: &[Value]) -> Result<String, JsTypeError> {
    let mut out = String::new();
    for (index, item) in items.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        match item {
            Value::Null => {}
            Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
            Value::Number(number) => out.push_str(&number.to_string()),
            Value::String(text) => out.push_str(text),
            Value::Array(inner) => out.push_str(&array_to_string(inner)?),
            Value::Object(map) => out.push_str(object_to_primitive(map)?),
        }
    }
    Ok(out)
}

/// `ToPrimitive` on a plain JSON object: its own non-callable `toString` leaves no usable method.
fn object_to_primitive(map: &Map<String, Value>) -> Result<&'static str, JsTypeError> {
    if map.contains_key("toString") {
        return Err(JsTypeError);
    }
    Ok("[object Object]")
}

/// `StringToNumber`: JS whitespace trim, `0x`/`0o`/`0b` integers, `Infinity`, and decimal literals.
pub fn string_to_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return 0.0;
    }
    if let Some(radix) = radix_prefix(trimmed) {
        return parse_radix(&trimmed[2..], radix);
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if is_decimal_literal(trimmed) {
        trimmed.parse::<f64>().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

fn radix_prefix(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    if bytes.len() < 3 || bytes[0] != b'0' {
        return None;
    }
    match bytes[1] {
        b'x' | b'X' => Some(16),
        b'o' | b'O' => Some(8),
        b'b' | b'B' => Some(2),
        _ => None,
    }
}

fn parse_radix(digits: &str, radix: u32) -> f64 {
    let mut value = 0.0_f64;
    for c in digits.chars() {
        match c.to_digit(radix) {
            Some(digit) => value = value * f64::from(radix) + f64::from(digit),
            None => return f64::NAN,
        }
    }
    value
}

/// `[+-]? (digits [. digits?] | . digits) ([eE] [+-]? digits)?`, the whole string.
fn is_decimal_literal(text: &str) -> bool {
    let body = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(at) => (&body[..at], Some(&body[at + 1..])),
        None => (body, None),
    };
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (mantissa, None),
    };
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = (!whole.is_empty() || fraction.is_some_and(|f| !f.is_empty()))
        && digits(whole)
        && fraction.is_none_or(digits);
    let exponent_ok = exponent.is_none_or(|e| {
        let e = e.strip_prefix(['+', '-']).unwrap_or(e);
        !e.is_empty() && digits(e)
    });
    mantissa_ok && exponent_ok
}

/// The value `content.parts` yields to `parts.length` and `parts[j]` in the dist loops.
pub enum Parts<'a> {
    Items(&'a [Value]),
    /// An object with a numeric `length`: indices are its own keys.
    Keyed(&'a Map<String, Value>, usize),
    /// Strings, numbers and booleans iterate as inert values, and objects without `length` as nothing.
    Empty,
}

impl<'a> Parts<'a> {
    pub fn count(&self) -> usize {
        match self {
            Parts::Items(items) => items.len(),
            Parts::Keyed(_, length) => *length,
            Parts::Empty => 0,
        }
    }

    pub fn get(&self, index: usize) -> Option<&'a Value> {
        match self {
            Parts::Items(items) => items.get(index),
            Parts::Keyed(map, _) => map.get(&index.to_string()),
            Parts::Empty => None,
        }
    }
}

/// `content.parts` for a truthy, non-string message content. Non-object content and a missing or
/// null `parts` throw on `.length`.
pub fn parts_of(content: &Value) -> Result<Parts<'_>, JsTypeError> {
    let object = content.as_object().ok_or(JsTypeError)?;
    match object.get("parts") {
        None | Some(Value::Null) => Err(JsTypeError),
        Some(Value::Array(items)) => Ok(Parts::Items(items)),
        Some(Value::Object(map)) => match map.get("length") {
            None => Ok(Parts::Empty),
            Some(length) => {
                let n = to_number(length)?;
                if n.is_finite() && n >= 1.0 && n.fract() == 0.0 {
                    Ok(Parts::Keyed(map, n as usize))
                } else {
                    Ok(Parts::Empty)
                }
            }
        },
        Some(_) => Ok(Parts::Empty),
    }
}
