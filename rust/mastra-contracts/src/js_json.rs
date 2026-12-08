//! JSON.stringify and JSON.parse for plain JSON values at the Mastra wire boundary.
//!
//! A JavaScript string may hold a lone surrogate (`"\ud83d"`), which a Rust `String` cannot. Such a unit is carried as a
//! stand-in code point from a private-use block, and every string operation here maps it back to its UTF-16 unit.

use std::borrow::Cow;

use serde_json::{Map, Value};

/// First code point of the 2048-code-point block that stands in for the lone surrogates `U+D800`..`U+DFFF`.
const STAND_IN_BASE: u32 = 0xF0000;
const STAND_IN_LAST: u32 = STAND_IN_BASE + 0x7FF;

/// A JSON text that cannot be parsed into a `Value` without the stand-in block colliding with its own code points.
#[derive(Debug)]
pub enum JsonParseError {
    /// The text already contains a code point of the stand-in block, so a lone surrogate cannot be told apart from it.
    ReservedCodePoint,
    Syntax(serde_json::Error),
}

impl std::fmt::Display for JsonParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReservedCodePoint => f.write_str(
                "registry text contains the reserved lone-surrogate stand-in code point U+F0000..U+F07FF",
            ),
            Self::Syntax(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for JsonParseError {}

/// `Object.entries` order: canonical array-index keys ascending, then the remaining keys in insertion order.
pub fn ordered_entries(map: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut indices: Vec<_> = map
        .iter()
        .filter_map(|(key, value)| array_index(key).map(|index| (index, key, value)))
        .collect();
    indices.sort_unstable_by_key(|&(index, _, _)| index);
    indices
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(map.iter().filter(|(key, _)| array_index(key).is_none()))
        .collect()
}

/// `Array.prototype.sort()` on strings: UTF-16 code unit order.
pub fn sort_js_strings(values: &mut [String]) {
    values.sort_by(|a, b| js_utf16_units(a).cmp(js_utf16_units(b)));
}

/// JavaScript `String.prototype.length` of a stand-in-carrying string.
pub fn js_utf16_len(text: &str) -> usize {
    js_utf16_units(text).count()
}

/// The string made of one UTF-16 code unit, as `String.fromCharCode` would build it: a surrogate unit becomes a stand-in.
pub fn js_string_from_unit(unit: u16) -> String {
    match stand_in_char(unit) {
        Some(ch) => ch.to_string(),
        None => String::from_utf16_lossy(&[unit]),
    }
}

/// Whether `text` holds a lone surrogate, which `encodeURIComponent` rejects.
pub fn contains_lone_surrogate(text: &str) -> bool {
    text.chars().any(|ch| lone_surrogate_unit(ch).is_some())
}

/// Replaces each stand-in with `U+FFFD`, which is how Node's UTF-8 encoder writes a lone surrogate.
pub fn lone_surrogates_as_replacement(text: &str) -> Cow<'_, str> {
    if !contains_lone_surrogate(text) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .map(|ch| {
                if lone_surrogate_unit(ch).is_some() {
                    '\u{fffd}'
                } else {
                    ch
                }
            })
            .collect(),
    )
}

/// The UTF-16 code units of `text`, with a stand-in yielding its lone surrogate unit.
pub fn js_utf16_units(text: &str) -> impl Iterator<Item = u16> + '_ {
    text.chars().flat_map(|ch| {
        let mut buf = [0u16; 2];
        let len = match lone_surrogate_unit(ch) {
            Some(unit) => {
                buf[0] = unit;
                1
            }
            None => ch.encode_utf16(&mut buf).len(),
        };
        buf.into_iter().take(len)
    })
}

/// The lone surrogate unit a stand-in code point carries.
fn lone_surrogate_unit(ch: char) -> Option<u16> {
    let code = u32::from(ch);
    (STAND_IN_BASE..=STAND_IN_LAST)
        .contains(&code)
        .then(|| 0xD800 + u16::try_from(code - STAND_IN_BASE).unwrap_or_default())
}

/// The stand-in code point for a lone surrogate unit.
fn stand_in_char(unit: u16) -> Option<char> {
    (0xD800..=0xDFFF)
        .contains(&unit)
        .then(|| char::from_u32(STAND_IN_BASE + u32::from(unit - 0xD800)))
        .flatten()
}

/// Parses JSON with `JSON.parse` semantics for lone surrogate escapes: `"\ud83d"` is kept as a stand-in, while a valid
/// pair decodes to its character.
pub fn parse_js_json(text: &str) -> Result<Value, JsonParseError> {
    if text.chars().any(|ch| lone_surrogate_unit(ch).is_some()) {
        return Err(JsonParseError::ReservedCodePoint);
    }
    serde_json::from_str(&stand_in_lone_escapes(text)).map_err(JsonParseError::Syntax)
}

/// Rewrites each lone `\uD800`..`\uDFFF` escape inside a string literal into its stand-in character. A high escape
/// followed by a low escape is a pair and is left for the parser.
fn stand_in_lone_escapes(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut out: Option<String> = None;
    let mut copied = 0;
    let mut in_string = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                in_string = !in_string;
                i += 1;
            }
            b'\\' if in_string => match escape_unit(bytes, i) {
                Some(unit) if (0xD800..=0xDBFF).contains(&unit) && low_escape_at(bytes, i + 6) => {
                    i += 12;
                }
                Some(unit) if (0xD800..=0xDFFF).contains(&unit) => {
                    let buf = out.get_or_insert_with(|| String::with_capacity(text.len() + 4));
                    buf.push_str(&text[copied..i]);
                    buf.extend(stand_in_char(unit));
                    i += 6;
                    copied = i;
                }
                Some(_) => i += 6,
                None => i += 2,
            },
            _ => i += 1,
        }
    }
    match out {
        None => Cow::Borrowed(text),
        Some(mut buf) => {
            buf.push_str(&text[copied..]);
            Cow::Owned(buf)
        }
    }
}

/// The unit of a `\uXXXX` escape starting at `at` (the backslash), when four hex digits follow the `u`.
fn escape_unit(bytes: &[u8], at: usize) -> Option<u16> {
    if bytes.get(at + 1) != Some(&b'u') {
        return None;
    }
    let digits = bytes.get(at + 2..at + 6)?;
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let text = std::str::from_utf8(digits).ok()?;
    u16::from_str_radix(text, 16).ok()
}

fn low_escape_at(bytes: &[u8], at: usize) -> bool {
    bytes.get(at) == Some(&b'\\')
        && escape_unit(bytes, at).is_some_and(|unit| (0xDC00..=0xDFFF).contains(&unit))
}

/// Writes an object with canonical array-index keys first, then ordinary insertion order.
pub fn write_js_object(map: &Map<String, Value>, out: &mut String) {
    out.push('{');
    for (index, (key, value)) in ordered_entries(map).into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        write_js_string(key, out);
        out.push(':');
        write_js_value(value, out);
    }
    out.push('}');
}

fn array_index(key: &str) -> Option<u32> {
    let first = *key.as_bytes().first()?;
    if key == "0" {
        return Some(0);
    }
    if !matches!(first, b'1'..=b'9') || key.len() > 10 {
        return None;
    }
    key.parse().ok().filter(|index| *index != u32::MAX)
}

/// Appends the JavaScript serialization of a deserialized, depth-bounded JSON value.
pub fn write_js_value(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => match number.as_f64().filter(|value| value.is_finite()) {
            Some(value) => out.push_str(ryu_js::Buffer::new().format_finite(value)),
            None => out.push_str("null"),
        },
        Value::String(text) => write_js_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_js_value(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => write_js_object(map, out),
    }
}

/// Appends a JSON string, with the same escapes as `JSON.stringify`: control characters and lone surrogates as `\uXXXX`.
pub fn write_js_string(text: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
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
            ch if ch < ' ' => {
                let byte = ch as usize;
                out.push_str("\\u00");
                out.push(char::from(HEX[byte >> 4]));
                out.push(char::from(HEX[byte & 0xf]));
            }
            ch => match lone_surrogate_unit(ch) {
                Some(unit) => {
                    out.push_str("\\u");
                    for shift in [12, 8, 4, 0] {
                        out.push(char::from(HEX[usize::from((unit >> shift) & 0xf)]));
                    }
                }
                None => out.push(ch),
            },
        }
    }
    out.push('"');
}
