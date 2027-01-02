use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeError(pub &'static str);

pub const NULLISH_READ: TypeError = TypeError("Cannot read properties of nullish value");

pub fn prop<'a>(value: Option<&'a Value>, key: &str) -> Result<Option<&'a Value>, TypeError> {
    match value {
        None | Some(Value::Null) => Err(NULLISH_READ),
        Some(Value::Object(map)) => Ok(map.get(key)),
        Some(_) => Ok(None),
    }
}

pub fn opt_prop<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::Object(map)) => map.get(key),
        Some(_) => None,
    }
}

pub fn js_length(value: Option<&Value>) -> Result<String, TypeError> {
    Ok(match value {
        Some(Value::String(text)) => text.encode_utf16().count().to_string(),
        Some(Value::Array(items)) => items.len().to_string(),
        _ => to_js_string(prop(value, "length")?),
    })
}

fn number_value(number: &serde_json::Number) -> f64 {
    match number.as_f64() {
        Some(value) => value,
        None => f64::NAN,
    }
}

pub fn to_js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number_to_string(number_value(number)),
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

pub fn length_prefixed(value: Option<&Value>) -> Result<String, TypeError> {
    Ok(format!("{}:{}", js_length(value)?, to_js_string(value)))
}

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
    let (mantissa, exp) = match sci.split_once('e') {
        Some(parts) => parts,
        None => (sci.as_str(), "0"),
    };
    let exp: i32 = match exp.parse() {
        Ok(exp) => exp,
        Err(_) => 0,
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let point = exp + 1;
    let k = match i32::try_from(digits.len()) {
        Ok(k) => k,
        Err(_) => i32::MAX,
    };
    let body = decimal_body(&digits, k, point);
    format!("{sign}{body}")
}

fn zeros(count: i32) -> String {
    match usize::try_from(count) {
        Ok(count) => "0".repeat(count),
        Err(_) => String::new(),
    }
}

fn split_digits(digits: &str, at: usize) -> (&str, &str) {
    let mut boundary = digits.len();
    for (count, (index, _)) in digits.char_indices().enumerate() {
        if count == at {
            boundary = index;
            break;
        }
    }
    match (digits.get(..boundary), digits.get(boundary..)) {
        (Some(head), Some(tail)) => (head, tail),
        _ => (digits, ""),
    }
}

fn decimal_body(digits: &str, k: i32, point: i32) -> String {
    if k <= point && point <= 21 {
        return format!("{digits}{}", zeros(point - k));
    }
    if 0 < point && point <= 21 {
        let at = match usize::try_from(point) {
            Ok(at) => at,
            Err(_) => digits.len(),
        };
        let (whole, fraction) = split_digits(digits, at);
        return format!("{whole}.{fraction}");
    }
    if -6 < point && point <= 0 {
        return format!("0.{}{digits}", zeros(-point));
    }
    let e = point - 1;
    let sign_e = if e < 0 { "-" } else { "+" };
    let (first, rest) = split_digits(digits, 1);
    let frac = if k > 1 {
        format!(".{rest}")
    } else {
        String::new()
    };
    format!("{first}{frac}e{sign_e}{}", e.abs())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thrown;

pub fn to_string(value: Option<&Value>) -> Result<String, Thrown> {
    Ok(match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number_to_string(number_value(number)),
        Some(Value::String(text)) => text.clone(),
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

pub fn json_stringify(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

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
            out.push_str(&number_to_string(number_value(number)));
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

fn array_index(key: &str) -> Option<u32> {
    let index: u32 = match key.parse() {
        Ok(index) => index,
        Err(_) => return None,
    };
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

pub fn string_arg(value: Option<&Value>) -> Result<&str, Thrown> {
    match value {
        Some(Value::String(text)) => Ok(text),
        _ => Err(Thrown),
    }
}

pub fn object_arg(value: &Value) -> Result<&Map<String, Value>, Thrown> {
    value.as_object().ok_or(Thrown)
}

pub fn array_arg(value: Option<&Value>) -> Result<&Vec<Value>, Thrown> {
    match value {
        Some(Value::Array(items)) => Ok(items),
        _ => Err(Thrown),
    }
}
