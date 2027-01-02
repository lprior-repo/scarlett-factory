use indexmap::IndexMap;
use serde_json::{Map, Value};
use std::borrow::Cow;
pub fn pairs(raw: Option<&str>) -> Vec<(Cow<'_, str>, Cow<'_, str>)> {
    let raw = match raw {
        Some(raw) => raw,
        None => "",
    };
    raw.split('&')
        .filter_map(|part| {
            let (key, value) = match part.split_once('=') {
                Some(parts) => parts,
                None => (part, ""),
            };
            let key = decode(key);
            (!key.is_empty()).then(|| (key, decode(value)))
        })
        .collect()
}
pub fn project<'a>(raw: Option<&str>, keys: &'a [&'a str]) -> IndexMap<&'a str, Vec<String>> {
    let mut plain: IndexMap<_, Vec<_>> = IndexMap::new();
    let mut brackets: IndexMap<_, Map<String, Value>> = IndexMap::new();
    for (key, value) in pairs(raw) {
        if let Some((parent, child)) = bracket_key(&key) {
            if let Some(&key) = keys.iter().find(|&&key| key == parent)
                && !matches!(child, "__proto__" | "prototype" | "constructor")
            {
                brackets
                    .entry(key)
                    .or_default()
                    .entry(child)
                    .or_insert_with(|| Value::String(value.into_owned()));
            }
        } else if let Some(&key) = keys.iter().find(|&&name| name == key) {
            plain.entry(key).or_default().push(value.into_owned());
        }
    }
    for (parent, children) in brackets {
        plain
            .entry(parent)
            .or_insert_with(|| vec![Value::Object(children).to_string()]);
    }
    plain
}
fn bracket_key(key: &str) -> Option<(&str, &str)> {
    let (parent, rest) = key.split_once('[')?;
    let child = rest.strip_suffix(']')?;
    (!parent.is_empty() && !child.is_empty() && !child.contains(']')).then_some((parent, child))
}
pub fn pg_array_text(values: &[String]) -> String {
    let mut out = String::from("{");
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('"');
        for ch in value.chars() {
            if matches!(ch, '"' | '\\') {
                out.push('\\');
            }
            out.push(ch);
        }
        out.push('"');
    }
    out.push('}');
    out
}
fn decode(raw: &str) -> Cow<'_, str> {
    let plus = if raw.contains('+') {
        Cow::Owned(raw.replace('+', " "))
    } else {
        Cow::Borrowed(raw)
    };
    if !plus.contains('%') {
        return plus;
    }
    let text = plus.as_ref();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    for _ in 0..text.len() {
        let Some(start) = rest.find('%') else {
            break;
        };
        let Some(prefix) = rest.get(..start) else {
            break;
        };
        out.push_str(prefix);
        let Some(tail) = rest.get(start..) else {
            break;
        };
        rest = tail;
        let run = escape_run_len(rest.as_bytes());
        if run == 0 {
            out.push('%');
            let Some(tail) = rest.get(1..) else {
                break;
            };
            rest = tail;
            continue;
        }
        let Some((escaped, tail)) = rest.split_at_checked(run) else {
            break;
        };
        match decode_run(escaped) {
            Some(decoded) => out.push_str(&decoded),
            None => out.push_str(escaped),
        }
        rest = tail;
    }
    out.push_str(rest);
    Cow::Owned(out)
}
fn escape_run_len(bytes: &[u8]) -> usize {
    let mut len = 0;
    for _ in 0..bytes.len() / 3 {
        let remaining = match bytes.get(len..) {
            Some(remaining) => remaining,
            None => break,
        };
        let [b'%', high, low, ..] = remaining else {
            break;
        };
        if !high.is_ascii_hexdigit() || !low.is_ascii_hexdigit() {
            break;
        }
        len += 3;
    }
    len
}
fn decode_run(escaped: &str) -> Option<String> {
    let bytes = escaped
        .as_bytes()
        .chunks_exact(3)
        .map(|escape| {
            let digits = match escape.get(1..) {
                Some(digits) => digits,
                None => return None,
            };
            let digits = match std::str::from_utf8(digits) {
                Ok(digits) => digits,
                Err(_) => return None,
            };
            match u8::from_str_radix(digits, 16) {
                Ok(byte) => Some(byte),
                Err(_) => None,
            }
        })
        .collect::<Option<Vec<u8>>>()?;
    match String::from_utf8(bytes) {
        Ok(decoded) => Some(decoded),
        Err(_) => None,
    }
}
