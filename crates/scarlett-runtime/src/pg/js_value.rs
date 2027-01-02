use indexmap::IndexMap;
use serde_json::{Number, Value};

pub type JsStr = Vec<u16>;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum JsValue {
    #[default]
    Null,
    Bool(bool),
    Number(Number),
    Str(JsStr),
    Array(Vec<JsValue>),
    Object(IndexMap<JsStr, JsValue>),
}

pub fn js_str(text: &str) -> JsStr {
    text.encode_utf16().collect()
}

pub fn js_text(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

impl JsValue {
    pub fn get(&self, key: &str) -> Option<&JsValue> {
        match self {
            JsValue::Object(entries) => entries.get(&js_str(key)),
            _ => None,
        }
    }

    pub fn string(text: &str) -> JsValue {
        JsValue::Str(js_str(text))
    }
}

impl From<&Value> for JsValue {
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => JsValue::Null,
            Value::Bool(flag) => JsValue::Bool(*flag),
            Value::Number(number) => JsValue::Number(number.clone()),
            Value::String(text) => JsValue::string(text),
            Value::Array(items) => JsValue::Array(items.iter().map(JsValue::from).collect()),
            Value::Object(entries) => JsValue::Object(
                entries
                    .iter()
                    .map(|(key, value)| (js_str(key), JsValue::from(value)))
                    .collect(),
            ),
        }
    }
}

pub fn truthy(value: &JsValue) -> bool {
    match value {
        JsValue::Null => false,
        JsValue::Bool(flag) => *flag,
        JsValue::Number(number) => number.as_f64().is_some_and(|f| f != 0.0),
        JsValue::Str(units) => !units.is_empty(),
        JsValue::Array(_) | JsValue::Object(_) => true,
    }
}

pub fn spread_into(target: &mut IndexMap<JsStr, JsValue>, source: &JsValue) {
    match source {
        JsValue::Object(entries) => {
            for (key, value) in entries {
                target.insert(key.clone(), value.clone());
            }
        }
        JsValue::Array(items) => {
            for (index, value) in items.iter().enumerate() {
                target.insert(js_str(&index.to_string()), value.clone());
            }
        }
        JsValue::Str(units) => {
            for (index, unit) in units.iter().enumerate() {
                target.insert(js_str(&index.to_string()), JsValue::Str(vec![*unit]));
            }
        }
        JsValue::Null | JsValue::Bool(_) | JsValue::Number(_) => {}
    }
}

pub fn same_as_json(actual: &JsValue, expected: &Value) -> bool {
    match (actual, expected) {
        (JsValue::Number(a), Value::Number(_)) => a.as_f64() == expected.as_f64(),
        (JsValue::Str(a), Value::String(b)) => *a == js_str(b),
        (JsValue::Bool(a), Value::Bool(b)) => a == b,
        (JsValue::Null, Value::Null) => true,
        _ => false,
    }
}

pub fn js_stringify(value: &JsValue) -> String {
    let mut out = String::new();
    write_js(value, &mut out);
    out
}

fn write_js(value: &JsValue, out: &mut String) {
    match value {
        JsValue::Object(entries) => write_object(entries, out),
        JsValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_js(item, out);
            }
            out.push(']');
        }
        JsValue::Str(units) => write_js_str(units, out),
        JsValue::Number(number) => out.push_str(&number.to_string()),
        JsValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsValue::Null => out.push_str("null"),
    }
}

fn write_js_str(units: &[u16], out: &mut String) {
    out.push('"');
    for decoded in char::decode_utf16(units.iter().copied()) {
        match decoded {
            Ok('"') => out.push_str("\\\""),
            Ok('\\') => out.push_str("\\\\"),
            Ok('\u{8}') => out.push_str("\\b"),
            Ok('\u{c}') => out.push_str("\\f"),
            Ok('\n') => out.push_str("\\n"),
            Ok('\r') => out.push_str("\\r"),
            Ok('\t') => out.push_str("\\t"),
            Ok(c) if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            Ok(c) => out.push(c),
            Err(lone) => out.push_str(&format!("\\u{:04x}", lone.unpaired_surrogate())),
        }
    }
    out.push('"');
}

fn write_object(entries: &IndexMap<JsStr, JsValue>, out: &mut String) {
    let mut indexed: Vec<(u32, &JsStr, &JsValue)> = Vec::new();
    let mut named: Vec<(&JsStr, &JsValue)> = Vec::new();
    for (key, value) in entries {
        match array_index(key) {
            Some(index) => indexed.push((index, key, value)),
            None => named.push((key, value)),
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    let ordered = indexed
        .iter()
        .map(|(_, key, value)| (*key, *value))
        .chain(named);
    out.push('{');
    for (position, (key, value)) in ordered.enumerate() {
        if position > 0 {
            out.push(',');
        }
        write_js_str(key, out);
        out.push(':');
        write_js(value, out);
    }
    out.push('}');
}

fn array_index(key: &[u16]) -> Option<u32> {
    let text = match String::from_utf16(key) {
        Ok(text) => text,
        Err(_) => return None,
    };
    let index: u32 = match text.parse() {
        Ok(index) => index,
        Err(_) => return None,
    };
    (index != u32::MAX && index.to_string() == text).then_some(index)
}
