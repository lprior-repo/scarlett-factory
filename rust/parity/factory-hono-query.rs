use std::borrow::Cow;

use indexmap::IndexMap;
use serde_json::{Map, Value};

pub(super) fn pairs(raw: Option<&str>) -> Vec<(Cow<'_, str>, Cow<'_, str>)> {
    raw.unwrap_or_default()
        .split('&')
        .filter_map(|part| {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            let key = decode(key);
            (!key.is_empty()).then(|| (key, decode(value)))
        })
        .collect()
}

// Pinned normalizeQueryParams: gather repeated values, and JSON-stringify
// bracket children only when the corresponding plain key is absent.
pub(super) fn project<'a>(
    raw: Option<&str>,
    keys: &'a [&'a str],
) -> IndexMap<&'a str, Vec<String>> {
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

pub(super) fn pg_array_text(values: &[String]) -> String {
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
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let run = escape_run_len(rest.as_bytes());
        if run == 0 {
            out.push('%');
            rest = &rest[1..];
            continue;
        }
        let (escaped, tail) = rest.split_at(run);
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
    while let [b'%', high, low, ..] = bytes.get(len..).unwrap_or_default()
        && high.is_ascii_hexdigit()
        && low.is_ascii_hexdigit()
    {
        len += 3;
    }
    len
}

fn decode_run(escaped: &str) -> Option<String> {
    let bytes = escaped
        .as_bytes()
        .chunks_exact(3)
        .map(|escape| u8::from_str_radix(std::str::from_utf8(&escape[1..]).ok()?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}
