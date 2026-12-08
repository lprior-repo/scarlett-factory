//! Text of a message as semantic recall embeds it: a port of the original's
//! `isTransientSignalMessage` (`@mastra/core/dist/signals-CqR_iWkg.js:42`),
//! `removeWorkingMemoryTags` (`message-list-i1bbRaI6.js:10866`), `isEmbeddable`
//! and `extractMessageEmbeddingText` (`run-registry-CCh16a_c.js:32963-32995`).
//!
//! Text is `[u16]` like the chunker, so lone surrogates pass through unchanged.
//! The message shape is the subset of the original's stored message that these
//! functions read; anything they never look at is not modelled.

use std::borrow::Cow;

use crate::chunk::is_js_space;

/// `WORKING_MEMORY_START_TAG` (message-list-i1bbRaI6.js:10817).
const WORKING_MEMORY_START_TAG: &[u16] = &utf16_const::<16>("<working_memory>");
/// `WORKING_MEMORY_END_TAG` (message-list-i1bbRaI6.js:10818).
const WORKING_MEMORY_END_TAG: &[u16] = &utf16_const::<17>("</working_memory>");

/// Compile-time ASCII to UTF-16 for the fixed tag strings above.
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

/// The `role` values the embedding filter distinguishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    System,
    Signal,
    Other,
}

/// One `text` entry of a content `parts` array. `text: None` is a part whose
/// `text` is not a string; the original treats it as empty and drops it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text { text: Option<Vec<u16>> },
    Other,
}

/// The `content` field of a message: a bare string, a structured object, or any
/// other JSON value (which the original never embeds).
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(Vec<u16>),
    Object {
        /// `content.content` when it is a string.
        content: Option<Vec<u16>>,
        /// `content.parts` when it is an array.
        parts: Option<Vec<Part>>,
        /// `content.metadata`; `Value::Null` when absent.
        metadata: serde_json::Value,
    },
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub role: Role,
    pub content: Content,
}

/// Port of `isTransientSignalMessage`: a `signal` message whose
/// `content.metadata.signal` object has `transient === true`.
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

/// Port of `isEmbeddable`: system messages and transient signals are never stored.
pub fn is_embeddable(message: &Message) -> bool {
    message.role != Role::System && !is_transient_signal(message)
}

/// Port of `removeWorkingMemoryTags`: deletes each `<working_memory>…</working_memory>`
/// span. An unclosed start tag keeps the rest of the text, as in the original.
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

/// `String.prototype.indexOf` over code units for a non-empty needle.
fn find(haystack: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if from >= haystack.len() {
        return None;
    }
    haystack[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| at + from)
}

/// `String.prototype.trim` over code units: the same whitespace set as `\s`.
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

/// `removeWorkingMemoryTags(text).trim()`, returned only when non-empty
/// (the original's `… || null`).
fn cleaned(text: &[u16]) -> Option<Vec<u16>> {
    let stripped = remove_working_memory_tags(text);
    let trimmed = trim(&stripped);
    (!trimmed.is_empty()).then(|| trimmed.to_vec())
}

/// Port of `extractMessageEmbeddingText`. Returns `None` when the original returns
/// `null`. Text parts are joined with a single space.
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
