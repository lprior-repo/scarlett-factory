use serde_json::Value;

use super::schema::MAX_DEPTH;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Suggestion {
    pub(super) path: String,
    pub(super) kind: String,
    pub(super) description: Option<String>,
}

pub(super) fn suggestions(schema: &Value) -> Vec<Suggestion> {
    let mut found = Vec::new();
    collect(schema, "", 1, &mut found);
    found
}

fn collect(container: &Value, parent: &str, depth: usize, found: &mut Vec<Suggestion>) {
    let Some(properties) = container.get("properties").and_then(Value::as_object) else {
        return;
    };
    if depth > MAX_DEPTH {
        return;
    }
    for (name, property) in properties {
        let path = format!("{parent}{name}");
        found.push(Suggestion {
            kind: match property.get("type") {
                Some(Value::Array(kinds)) => kinds
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" | "),
                Some(Value::String(kind)) => kind.clone(),
                _ => String::new(),
            },
            description: property
                .get("description")
                .or_else(|| property.get("title"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            path: path.clone(),
        });
        collect(property, &format!("{path}."), depth + 1, found);
        if let Some(items) = property.get("items") {
            collect(items, &format!("{path}[]."), depth + 1, found);
        }
    }
}

const fn names_a_path(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'[' | b']')
}

pub(super) fn typed_prefix(before: &str) -> Option<&str> {
    let start = before.len()
        - before
            .bytes()
            .rev()
            .take_while(|byte| names_a_path(*byte))
            .count();
    let prefix = before.get(..start)?;
    let typed = before.get(start..)?;
    prefix.ends_with("{{").then_some(typed)
}

pub(super) fn matching<'a>(all: &'a [Suggestion], prefix: &str) -> Vec<&'a Suggestion> {
    let prefix = prefix.to_lowercase();
    all.iter()
        .filter(|suggestion| suggestion.path.to_lowercase().starts_with(&prefix))
        .collect()
}

pub(super) fn complete(text: &str, caret: usize, path: &str) -> Option<(String, usize)> {
    let (before, after) = (text.get(..caret)?, text.get(caret..)?);
    let start = caret - typed_prefix(before)?.len();
    let rest = after.bytes().take_while(|byte| names_a_path(*byte)).count();
    let remainder = after.get(rest..)?;
    let tail = if remainder.starts_with("}}") {
        remainder
    } else {
        after
    };
    let closing = if tail.starts_with("}}") { "" } else { "}}" };
    let completed = [text.get(..start)?, path, closing, tail].concat();
    Some((completed, start + path.len() + closing.len()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Piece<'a> {
    Text(&'a str),
    Variable(&'a str),
}

fn is_variable(name: &str) -> bool {
    name.split('.').all(|part| {
        part.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

pub(super) fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut found = Vec::new();
    let (mut shown, mut cursor) = (0, 0);
    while let Some(offset) = text.get(cursor..).and_then(|rest| rest.find("{{")) {
        let start = cursor + offset;
        let name = start + 2;
        let length = text.get(name..).and_then(|rest| rest.find("}}"));
        match length {
            Some(length)
                if text
                    .get(name..name + length)
                    .is_some_and(|name| is_variable(name)) =>
            {
                let end = name + length + 2;
                if shown < start {
                    let Some(text) = text.get(shown..start) else {
                        break;
                    };
                    found.push(Piece::Text(text));
                }
                let Some(variable) = text.get(start..end) else {
                    break;
                };
                found.push(Piece::Variable(variable));
                (shown, cursor) = (end, end);
            }
            Some(_) => cursor = start + 1,
            None => break,
        }
    }
    if shown < text.len() {
        let Some(text) = text.get(shown..) else {
            return found;
        };
        found.push(Piece::Text(text));
    }
    found
}

pub(super) fn utf8_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    text.char_indices()
        .find(|(_, letter)| {
            let reached = units >= utf16;
            units += letter.len_utf16();
            reached
        })
        .map_or(text.len(), |(index, _)| index)
}

pub(super) fn utf16_offset(text: &str, utf8: usize) -> usize {
    match text.get(..utf8) {
        Some(prefix) => prefix.encode_utf16().count(),
        None => text.encode_utf16().count(),
    }
}
