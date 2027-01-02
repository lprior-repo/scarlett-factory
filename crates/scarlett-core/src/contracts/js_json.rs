use serde_json::{Map, Value};
use std::borrow::Cow;
use std::iter::Peekable;
use std::str::CharIndices;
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
                buf = [unit, 0];
                1
            }
            Glyph::Char(ch) => ch.encode_utf16(&mut buf).len(),
        };
        buf.into_iter().take(len)
    })
}
fn lone_surrogate_unit(ch: char) -> Option<u16> {
    let code = u32::from(ch);
    if !(STAND_IN_BASE..=STAND_IN_LAST).contains(&code) {
        return None;
    }
    match u16::try_from(code - STAND_IN_BASE) {
        Ok(offset) => Some(0xD800 + offset),
        Err(_) => None,
    }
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
            if let Some(rest) = text.get(copied..) {
                buf.push_str(rest);
            }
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
    if let Some(pending) = text.get(*copied..upto) {
        buf.push_str(pending);
    }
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
    let text = match std::str::from_utf8(digits) {
        Ok(text) => text,
        Err(_) => return None,
    };
    match u16::from_str_radix(text, 16) {
        Ok(unit) => Some(unit),
        Err(_) => None,
    }
}
fn low_escape_at(bytes: &[u8], at: usize) -> bool {
    bytes.get(at) == Some(&b'\\')
        && escape_unit(bytes, at).is_some_and(|unit| (0xDC00..=0xDFFF).contains(&unit))
}
pub fn within_json_limits(root: &Value, max_depth: usize, max_nodes: usize) -> bool {
    let mut pending = vec![(root, 0usize)];
    let Some(mut remaining) = max_nodes.checked_sub(1) else {
        return false;
    };
    while let Some((node, depth)) = pending.pop() {
        let count = match node {
            Value::Object(fields) => fields.len(),
            Value::Array(items) => items.len(),
            _ => continue,
        };
        if depth >= max_depth || count > remaining {
            return false;
        }
        remaining -= count;
        match node {
            Value::Object(fields) => {
                pending.extend(fields.values().map(|child| (child, depth + 1)))
            }
            Value::Array(items) => pending.extend(items.iter().map(|child| (child, depth + 1))),
            _ => {}
        }
    }
    true
}
#[test]
fn traversal_limits_count_siblings_and_containers() {
    let value = serde_json::json!({"x":[1,2]});
    assert!(within_json_limits(&value, 2, 4));
    assert!(!within_json_limits(&value, 1, 4));
    assert!(!within_json_limits(&value, 2, 3));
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
    match key.parse() {
        Ok(index) if index != u32::MAX => Some(index),
        _ => None,
    }
}
pub fn js_number(raw: Option<&str>) -> f64 {
    let Some(raw) = raw else {
        return f64::NAN;
    };
    let text = raw.trim_matches(crate::contracts::js_whitespace);
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = text.strip_prefix(prefix) {
            return radix_value(digits, radix);
        }
    }
    decimal_value(text)
}
fn radix_value(digits: &str, radix: u32) -> f64 {
    if digits.is_empty() {
        return f64::NAN;
    }
    let mut value = 0.0_f64;
    for c in digits.chars() {
        let Some(digit) = c.to_digit(radix) else {
            return f64::NAN;
        };
        value = value * f64::from(radix) + f64::from(digit);
    }
    value
}
fn decimal_value(text: &str) -> f64 {
    let body = match text.strip_prefix('+').or_else(|| text.strip_prefix('-')) {
        Some(body) => body,
        None => text,
    };
    if body == "Infinity" {
        return if text.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    if !is_decimal_literal(body) {
        return f64::NAN;
    }
    match text.parse::<f64>() {
        Ok(number) => number,
        Err(_) => f64::NAN,
    }
}
fn is_decimal_literal(body: &str) -> bool {
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(index) => match (body.get(..index), body.get(index + 1..)) {
            (Some(mantissa), Some(exponent)) => (mantissa, Some(exponent)),
            _ => (body, None),
        },
        None => (body, None),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some(parts) => parts,
        None => (mantissa, ""),
    };
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let mantissa_ok =
        (!int_part.is_empty() || !frac_part.is_empty()) && digits(int_part) && digits(frac_part);
    let exponent_ok = exponent.is_none_or(|exponent| {
        let digits = match exponent
            .strip_prefix('+')
            .or_else(|| exponent.strip_prefix('-'))
        {
            Some(digits) => digits,
            None => exponent,
        };
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    });
    mantissa_ok && exponent_ok
}
pub(crate) fn array_index_units(key: &[u16]) -> Option<u32> {
    let (&first, rest) = key.split_first()?;
    if key.len() > 10 {
        return None;
    }
    if first == u16::from(b'0') {
        return rest.is_empty().then_some(0);
    }
    if !(u16::from(b'1')..=u16::from(b'9')).contains(&first) {
        return None;
    }
    let mut index = u32::from(first - u16::from(b'0'));
    for &unit in rest {
        if !(u16::from(b'0')..=u16::from(b'9')).contains(&unit) {
            return None;
        }
        index = index
            .checked_mul(10)?
            .checked_add(u32::from(unit - u16::from(b'0')))?;
    }
    (index != u32::MAX).then_some(index)
}
pub fn write_js_value(value: &Value, out: &mut String) {
    enum Task<'a> {
        Visit(&'a Value),
        Key(&'a str),
        Token(char),
    }
    let mut stack = vec![Task::Visit(value)];
    while let Some(task) = stack.pop() {
        let value = match task {
            Task::Visit(value) => value,
            Task::Key(key) => {
                write_js_string(key, out);
                out.push(':');
                continue;
            }
            Task::Token(c) => {
                out.push(c);
                continue;
            }
        };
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
                stack.push(Task::Token(']'));
                for (index, item) in items.iter().enumerate().rev() {
                    stack.push(Task::Visit(item));
                    if index > 0 {
                        stack.push(Task::Token(','));
                    }
                }
            }
            Value::Object(fields) => {
                out.push('{');
                stack.push(Task::Token('}'));
                for (index, (key, item)) in ordered_entries(fields).into_iter().enumerate().rev() {
                    stack.push(Task::Visit(item));
                    stack.push(Task::Key(key));
                    if index > 0 {
                        stack.push(Task::Token(','));
                    }
                }
            }
        }
    }
}
fn hex_digit(index: u32) -> Option<char> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let index = match usize::try_from(index) {
        Ok(index) => index,
        Err(_) => return None,
    };
    HEX.get(index).copied().map(char::from)
}

pub fn write_js_string(text: &str, out: &mut String) {
    out.push('"');
    for glyph in glyphs(text) {
        match glyph {
            Glyph::Lone(unit) => {
                out.push_str("\\u");
                for shift in [12u32, 8, 4, 0] {
                    if let Some(digit) = hex_digit(u32::from((unit >> shift) & 0xf)) {
                        out.push(digit);
                    }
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
                    let code = u32::from(ch);
                    out.push_str("\\u00");
                    if let Some(digit) = hex_digit(code >> 4) {
                        out.push(digit);
                    }
                    if let Some(digit) = hex_digit(code & 0xf) {
                        out.push(digit);
                    }
                }
                ch => out.push(ch),
            },
        }
    }
    out.push('"');
}
