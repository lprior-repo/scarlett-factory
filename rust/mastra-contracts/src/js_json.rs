use std::borrow::Cow;
use std::iter::Peekable;
use std::str::CharIndices;

use serde_json::{Map, Value};

const STAND_IN_BASE: u32 = 0xF0000;
const STAND_IN_LAST: u32 = STAND_IN_BASE + 0x7FF;
const ESCAPE: char = '\u{10FFFF}';

enum Glyph {
    Char(char),
    Lone(u16),
}

fn glyphs(text: &str) -> impl Iterator<Item = Glyph> + '_ {
    let mut chars = text.chars();
    std::iter::from_fn(move || {
        let ch = chars.next()?;
        if ch == ESCAPE {
            return chars.next().map(Glyph::Char);
        }
        Some(match lone_surrogate_unit(ch) {
            Some(unit) => Glyph::Lone(unit),
            None => Glyph::Char(ch),
        })
    })
}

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

pub fn sort_js_strings(values: &mut [String]) {
    values.sort_by(|a, b| js_utf16_units(a).cmp(js_utf16_units(b)));
}

pub fn js_utf16_len(text: &str) -> usize {
    js_utf16_units(text).count()
}

pub fn js_string_from_unit(unit: u16) -> String {
    match stand_in_char(unit) {
        Some(ch) => ch.to_string(),
        None => String::from_utf16_lossy(&[unit]),
    }
}

pub fn contains_lone_surrogate(text: &str) -> bool {
    glyphs(text).any(|glyph| matches!(glyph, Glyph::Lone(_)))
}

pub fn lone_surrogates_as_replacement(text: &str) -> Cow<'_, str> {
    if !text
        .chars()
        .any(|ch| ch == ESCAPE || lone_surrogate_unit(ch).is_some())
    {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        glyphs(text)
            .map(|glyph| match glyph {
                Glyph::Char(ch) => ch,
                Glyph::Lone(_) => '\u{fffd}',
            })
            .collect(),
    )
}

pub fn js_utf16_units(text: &str) -> impl Iterator<Item = u16> + '_ {
    glyphs(text).flat_map(|glyph| {
        let mut buf = [0u16; 2];
        let len = match glyph {
            Glyph::Lone(unit) => {
                buf[0] = unit;
                1
            }
            Glyph::Char(ch) => ch.encode_utf16(&mut buf).len(),
        };
        buf.into_iter().take(len)
    })
}

fn lone_surrogate_unit(ch: char) -> Option<u16> {
    let code = u32::from(ch);
    (STAND_IN_BASE..=STAND_IN_LAST)
        .contains(&code)
        .then(|| 0xD800 + u16::try_from(code - STAND_IN_BASE).unwrap_or_default())
}

fn stand_in_char(unit: u16) -> Option<char> {
    (0xD800..=0xDFFF)
        .contains(&unit)
        .then(|| char::from_u32(STAND_IN_BASE + u32::from(unit - 0xD800)))
        .flatten()
}

pub fn parse_js_json(text: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(&store_string_literals(text))
}

fn store_string_literals(text: &str) -> Cow<'_, str> {
    let bytes = text.as_bytes();
    let mut out: Option<String> = None;
    let mut copied = 0;
    let mut in_string = false;
    let mut chars = text.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        if !in_string {
            in_string = ch == '"';
            continue;
        }
        match ch {
            '"' => in_string = false,
            '\\' => match escape_unit(bytes, at) {
                Some(unit) if (0xD800..=0xDBFF).contains(&unit) && low_escape_at(bytes, at + 6) => {
                    skip_before(&mut chars, at + 12);
                }
                Some(unit) if (0xD800..=0xDFFF).contains(&unit) => {
                    let buf = flush(text, &mut out, &mut copied, at);
                    buf.extend(stand_in_char(unit));
                    skip_before(&mut chars, at + 6);
                    copied = at + 6;
                }
                Some(_) => skip_before(&mut chars, at + 6),
                None => {
                    chars.next();
                }
            },
            ch if ch == ESCAPE || lone_surrogate_unit(ch).is_some() => {
                let buf = flush(text, &mut out, &mut copied, at);
                buf.push(ESCAPE);
                buf.push(ch);
                copied = at + ch.len_utf8();
            }
            _ => {}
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

fn flush<'a>(
    text: &str,
    out: &'a mut Option<String>,
    copied: &mut usize,
    upto: usize,
) -> &'a mut String {
    let buf = out.get_or_insert_with(|| String::with_capacity(text.len() + 8));
    buf.push_str(&text[*copied..upto]);
    *copied = upto;
    buf
}

fn skip_before(chars: &mut Peekable<CharIndices<'_>>, target: usize) {
    while let Some(&(at, _)) = chars.peek() {
        if at >= target {
            break;
        }
        chars.next();
    }
}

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

pub fn array_index(key: &str) -> Option<u32> {
    let first = *key.as_bytes().first()?;
    if key == "0" {
        return Some(0);
    }
    if !matches!(first, b'1'..=b'9') || key.len() > 10 {
        return None;
    }
    key.parse().ok().filter(|index| *index != u32::MAX)
}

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

pub fn write_js_string(text: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push('"');
    for glyph in glyphs(text) {
        match glyph {
            Glyph::Lone(unit) => {
                out.push_str("\\u");
                for shift in [12, 8, 4, 0] {
                    out.push(char::from(HEX[usize::from((unit >> shift) & 0xf)]));
                }
            }
            Glyph::Char(ch) => match ch {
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
                ch => out.push(ch),
            },
        }
    }
    out.push('"');
}
