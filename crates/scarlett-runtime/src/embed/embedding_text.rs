use std::borrow::Cow;

use crate::embed::chunk::is_js_space;

const WORKING_MEMORY_START_TAG: &[u16] = &utf16_const::<16>("<working_memory>");
const WORKING_MEMORY_END_TAG: &[u16] = &utf16_const::<17>("</working_memory>");

const fn utf16_const<const N: usize>(ascii: &str) -> [u16; N] {
    let bytes = ascii.as_bytes();
    assert!(bytes.len() == N, "tag length must match its array size");
    let mut out = [0_u16; N];
    let mut i = 0;
    while i < N {
        out[i] = bytes[i] as u16;
        i += 1;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    System,
    Signal,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text { text: Option<Vec<u16>> },
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(Vec<u16>),
    Object {
        content: Option<Vec<u16>>,
        parts: Option<Vec<Part>>,
        metadata: serde_json::Value,
    },
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub role: Role,
    pub content: Content,
}

pub fn is_transient_signal(message: &Message) -> bool {
    if message.role != Role::Signal {
        return false;
    }
    let Content::Object { metadata, .. } = &message.content else {
        return false;
    };
    metadata
        .get("signal")
        .and_then(serde_json::Value::as_object)
        .and_then(|signal| signal.get("transient"))
        .is_some_and(|transient| transient == &serde_json::Value::Bool(true))
}

pub fn is_embeddable(message: &Message) -> bool {
    message.role != Role::System && !is_transient_signal(message)
}

pub fn remove_working_memory_tags(text: &[u16]) -> Cow<'_, [u16]> {
    let Some(first) = find(text, WORKING_MEMORY_START_TAG, 0) else {
        return Cow::Borrowed(text);
    };
    let mut result = Vec::with_capacity(text.len());
    let mut pos = 0;
    let mut start = first;
    loop {
        result.extend_from_slice(&text[pos..start]);
        let Some(end) = find(
            text,
            WORKING_MEMORY_END_TAG,
            start + WORKING_MEMORY_START_TAG.len(),
        ) else {
            result.extend_from_slice(&text[start..]);
            break;
        };
        pos = end + WORKING_MEMORY_END_TAG.len();
        if pos >= text.len() {
            break;
        }
        match find(text, WORKING_MEMORY_START_TAG, pos) {
            Some(next) => start = next,
            None => {
                result.extend_from_slice(&text[pos..]);
                break;
            }
        }
    }
    Cow::Owned(result)
}

fn find(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if from >= haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| at + from)
}

fn trim(units: &[u16]) -> &[u16] {
    let start = units
        .iter()
        .position(|&unit| !is_js_space(unit))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|&unit| !is_js_space(unit))
        .map_or(start, |last| last + 1);
    &units[start..end]
}

fn cleaned(text: &[u16]) -> Option<Vec<u16>> {
    let stripped = remove_working_memory_tags(text);
    let trimmed = trim(&stripped);
    (!trimmed.is_empty()).then(|| trimmed.to_vec())
}

pub fn extract_message_embedding_text(message: &Message) -> Option<Vec<u16>> {
    if !is_embeddable(message) {
        return None;
    }
    match &message.content {
        Content::Text(text) => cleaned(text),
        Content::Object { content, parts, .. } => {
            if let Some(text) = content.as_deref().and_then(cleaned) {
                return Some(text);
            }
            let parts = parts.as_ref()?;
            let mut joined: Vec<u16> = Vec::new();
            for part in parts {
                let Part::Text { text } = part else {
                    continue;
                };
                let Some(cleaned_part) = text.as_deref().and_then(cleaned) else {
                    continue;
                };
                if !joined.is_empty() {
                    joined.push(u16::from(b' '));
                }
                joined.extend_from_slice(&cleaned_part);
            }
            (!joined.is_empty()).then_some(joined)
        }
        Content::Other => None,
    }
}
