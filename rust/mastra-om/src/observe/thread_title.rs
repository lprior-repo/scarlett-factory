//! Thread-title resolution. Port of the `<thread-title>` extraction in `parseMemorySectionXml`
//! (`@mastra/memory` `dist/src-CHDmfrJu.js:27630-27631`) and of `resolveThreadTitleUpdate`
//! (`:34347-34353`). `isThreadTitlePinned` is `metadata.titlePinned === true`
//! (`@mastra/core` `dist/stream-DuYKlc4x.js`).
//!
//! Persisting the chosen title (`storage.updateThread`) is not ported here.

use serde_json::Value;

use super::js_text::{js_trim, utf16_len};

const OPEN_TAG: &[u8] = b"<thread-title>";
const CLOSE_TAG: &[u8] = b"</thread-title>";
const MIN_TITLE_UTF16_UNITS: usize = 3;

/// The thread fields title resolution reads.
#[derive(Clone, Copy, Debug)]
pub struct ThreadState<'a> {
    pub title: Option<&'a str>,
    /// Thread metadata; `titlePinned: true` keeps the current title.
    pub metadata: &'a Value,
}

/// Start offsets of each line, where the original's `m`-flag `^` can match: after `\n`, `\r`,
/// `\u2028` or `\u2029`, plus offset 0.
fn line_starts(content: &str) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(0).chain(content.char_indices().filter_map(|(index, ch)| {
        matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}').then_some(index + ch.len_utf8())
    }))
}

/// Matches `^[ \t]*<thread-title>([\s\S]*?)</thread-title>` (`i` and `m` flags) at `start` and
/// returns the raw capture for the first match in `content`.
fn capture_at(content: &str, start: usize) -> Option<&str> {
    let line = content.as_bytes().get(start..)?;
    let indent = line
        .iter()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    let after_indent = line.get(indent..)?;
    if !after_indent
        .get(..OPEN_TAG.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(OPEN_TAG))
    {
        return None;
    }
    let body = after_indent.get(OPEN_TAG.len()..)?;
    let close = body
        .windows(CLOSE_TAG.len())
        .position(|window| window.eq_ignore_ascii_case(CLOSE_TAG))?;
    // Offsets are ASCII-delimited, so both ends fall on UTF-8 char boundaries.
    let capture_start = start + indent + OPEN_TAG.len();
    content.get(capture_start..capture_start + close)
}

/// Extracts the trimmed `<thread-title>` from a memory section. Only the first match counts, and an
/// empty or whitespace-only title yields `None`.
pub fn parse_thread_title(memory_section: &str) -> Option<&str> {
    line_starts(memory_section)
        .find_map(|start| capture_at(memory_section, start))
        .map(js_trim)
        .filter(|title| !title.is_empty())
}

/// Extracts the trimmed `<thread-title>` from one `<thread id="...">` block of a multi-thread
/// section. This is the unanchored, case-insensitive match of `observeThreadSections`
/// (`dist/src-CHDmfrJu.js:27518`), unlike the line-anchored `parse_thread_title`. Only the first
/// match counts; an empty title yields `None`.
pub fn parse_thread_block_title(thread_content: &str) -> Option<&str> {
    let bytes = thread_content.as_bytes();
    let open = bytes
        .windows(OPEN_TAG.len())
        .position(|window| window.eq_ignore_ascii_case(OPEN_TAG))?;
    let body_start = open + OPEN_TAG.len();
    let close = bytes
        .get(body_start..)?
        .windows(CLOSE_TAG.len())
        .position(|window| window.eq_ignore_ascii_case(CLOSE_TAG))?;
    // Tags are ASCII, so both ends fall on UTF-8 char boundaries.
    thread_content
        .get(body_start..body_start + close)
        .map(js_trim)
        .filter(|title| !title.is_empty())
}

fn is_title_pinned(metadata: &Value) -> bool {
    metadata.get("titlePinned").and_then(Value::as_bool) == Some(true)
}

/// `resolveThreadTitleUpdate`: the trimmed candidate when it should be persisted, or `None` when
/// the current title stays. The candidate must be at least three UTF-16 units, must differ from the
/// current title, and the thread must not be pinned.
pub fn resolve_thread_title_update<'a>(
    thread: ThreadState<'a>,
    generated_title: Option<&'a str>,
) -> Option<&'a str> {
    let candidate = js_trim(generated_title?);
    if utf16_len(candidate) < MIN_TITLE_UTF16_UNITS {
        return None;
    }
    if is_title_pinned(thread.metadata) {
        return None;
    }
    if thread.title.map(js_trim) == Some(candidate) {
        return None;
    }
    Some(candidate)
}
