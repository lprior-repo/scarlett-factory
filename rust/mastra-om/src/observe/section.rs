//! Tag sections of observer output, hand-matched to the JavaScript regexes in
//! `parseMemorySectionXml` (`@mastra/memory` `dist/src-CHDmfrJu.js:27614`) and the
//! `<thread-title>` match of `parseObserverOutput` (`dist/src-CHDmfrJu.js:27591`).
//! Those regexes use the `m` flag (`^`/`$` at JS line terminators) and `i` (ASCII folding only,
//! since without `u` a non-ASCII character never canonicalises to an ASCII one).

use super::js_text::{is_js_space, js_trim_start};

/// JS line terminators: where `^` (after) and `$` (before) match under the `m` flag.
fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn at_line_start(content: &str, index: usize) -> bool {
    index == 0
        || content[..index]
            .chars()
            .next_back()
            .is_some_and(is_line_terminator)
}

/// ASCII case-insensitive test that `needle` (ASCII) occurs at byte `index`.
fn starts_with_ci(content: &str, index: usize, needle: &str) -> bool {
    content
        .as_bytes()
        .get(index..index + needle.len())
        .is_some_and(|bytes| bytes.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Byte offset of the first ASCII case-insensitive occurrence of `needle` in `haystack`.
fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
}

/// Index just past `[ \t]*<open>` when that opener starts at `start`.
fn opener_end(content: &str, start: usize, open: &str) -> Option<usize> {
    let bytes = content.as_bytes();
    let mut index = start;
    while bytes.get(index).is_some_and(|b| matches!(b, b' ' | b'\t')) {
        index += 1;
    }
    starts_with_ci(content, index, open).then_some(index + open.len())
}

/// Alternative 1, `([^\r\n]*?)</tag>[ \t]*$`: the first closer on the opener's physical line
/// (`[^\r\n]` may cross U+2028/U+2029) that is followed only by `[ \t]*` and a line end.
/// Returns `(capture_end, match_end)`.
fn same_line_close(content: &str, from: usize, close: &str) -> Option<(usize, usize)> {
    for (offset, ch) in content[from..].char_indices() {
        if matches!(ch, '\n' | '\r') {
            return None;
        }
        let index = from + offset;
        if !starts_with_ci(content, index, close) {
            continue;
        }
        let after = index + close.len();
        let rest = &content[after..];
        let trailing = rest.len() - rest.trim_start_matches([' ', '\t']).len();
        let tail = &rest[trailing..];
        if tail.is_empty() || tail.starts_with(is_line_terminator) {
            return Some((index, after + trailing));
        }
    }
    None
}

/// Alternative 2, `([\s\S]*?)^[ \t]*</tag>`: the first line-start closer after the opener.
/// Returns `(capture_end, match_end)`.
fn line_start_close(content: &str, from: usize, close: &str) -> Option<(usize, usize)> {
    content[from..]
        .char_indices()
        .map(|(offset, _)| from + offset)
        .find_map(|index| {
            if !at_line_start(content, index) {
                return None;
            }
            let mut cursor = index;
            while content
                .as_bytes()
                .get(cursor)
                .is_some_and(|b| matches!(b, b' ' | b'\t'))
            {
                cursor += 1;
            }
            starts_with_ci(content, cursor, close).then_some((index, cursor + close.len()))
        })
}

/// Captured bodies of every (`global`) or the first `<tag>…</tag>` section, as
/// `m[1] ?? m[2]` in `parseMemorySectionXml`. Bodies are untrimmed.
pub fn section_bodies<'a>(content: &'a str, tag: &str, global: bool) -> Vec<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut bodies = Vec::new();
    let mut cursor = 0usize;
    loop {
        let found = content[cursor..]
            .char_indices()
            .map(|(offset, _)| cursor + offset)
            .filter(|&start| at_line_start(content, start))
            .find_map(|start| {
                let body_start = opener_end(content, start, &open)?;
                same_line_close(content, body_start, &close)
                    .or_else(|| line_start_close(content, body_start, &close))
                    .map(|(capture_end, match_end)| (body_start, capture_end, match_end))
            });
        let Some((body_start, capture_end, match_end)) = found else {
            break;
        };
        bodies.push(&content[body_start..capture_end]);
        if !global {
            break;
        }
        cursor = match_end;
    }
    bodies
}

/// `extractListItemsOnly` (`dist/src-CHDmfrJu.js:27638`): lines matching `/^\s*[-*]\s/` or
/// `/^\s*\d+\.\s/`, joined by `\n`, then trimmed. Lines split on `\n` only.
pub fn extract_list_items_only(content: &str) -> String {
    let lines: Vec<&str> = content
        .split('\n')
        .filter(|line| is_list_item(line))
        .collect();
    super::js_text::js_trim(&lines.join("\n")).to_owned()
}

fn is_list_item(line: &str) -> bool {
    let rest = js_trim_start(line);
    let mut chars = rest.chars();
    if matches!(chars.next(), Some('-' | '*')) {
        return chars.next().is_some_and(is_js_space);
    }
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    digits > 0
        && rest[digits..]
            .strip_prefix('.')
            .and_then(|after| after.chars().next())
            .is_some_and(is_js_space)
}

/// First `<tag>…</tag>` match at or after `from`, unanchored and ASCII case-insensitive, as
/// `/<tag>([\s\S]*?)<\/tag>/i`. Returns `(opener_start, body_start, body_end, match_end)`. An
/// opener without a later closer cannot match, and neither can any later opener.
fn tag_match(
    text: &str,
    from: usize,
    open: &str,
    close: &str,
) -> Option<(usize, usize, usize, usize)> {
    let opener_start = from + find_ci(&text[from..], open)?;
    let body_start = opener_start + open.len();
    let body_end = body_start + find_ci(&text[body_start..], close)?;
    Some((opener_start, body_start, body_end, body_end + close.len()))
}

/// Every non-overlapping `<tag>…</tag>` capture, left to right, as `matchAll` with the `gi` flags.
pub fn tag_bodies<'a>(text: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut bodies = Vec::new();
    let mut cursor = 0usize;
    while let Some((_, body_start, body_end, match_end)) = tag_match(text, cursor, &open, &close) {
        bodies.push(&text[body_start..body_end]);
        cursor = match_end;
    }
    bodies
}

/// Capture of the first `<tag>…</tag>` match, unanchored and case-insensitive.
pub fn first_tag_body<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    tag_match(text, 0, &open, &close)
        .map(|(_, body_start, body_end, _)| &text[body_start..body_end])
}

/// `text.replace(/<tag>[\s\S]*?<\/tag>/i, "")`: removes only the first match.
pub fn remove_first_tag_block(text: &str, tag: &str) -> String {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    match tag_match(text, 0, &open, &close) {
        Some((opener_start, _, _, match_end)) => {
            format!("{}{}", &text[..opener_start], &text[match_end..])
        }
        None => text.to_owned(),
    }
}

/// `text.replace(/[ \t]*<tag>[\s\S]*?<\/tag>\s*/gi, "")`: every block with its leading blanks
/// and trailing JS whitespace removed.
pub fn strip_tag_blocks(text: &str, tag: &str) -> String {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some((opener_start, _, _, match_end)) = tag_match(text, cursor, &open, &close) {
        let mut start = opener_start;
        while start > cursor && matches!(text.as_bytes()[start - 1], b' ' | b'\t') {
            start -= 1;
        }
        let rest = &text[match_end..];
        let trailing = rest.len() - rest.trim_start_matches(is_js_space).len();
        out.push_str(&text[cursor..start]);
        cursor = match_end + trailing;
    }
    out.push_str(&text[cursor..]);
    out
}

/// `/^[ \t]*<tag>([\s\S]*?)^[ \t]*<\/tag>/im`: the first line-start opener with a line-start
/// closer after it. A same-line closer does not count, unlike `section_bodies`.
pub fn line_start_body<'a>(content: &'a str, tag: &str) -> Option<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    content
        .char_indices()
        .map(|(index, _)| index)
        .filter(|&start| at_line_start(content, start))
        .find_map(|start| {
            let body_start = opener_end(content, start, &open)?;
            line_start_close(content, body_start, &close)
                .map(|(capture_end, _)| &content[body_start..capture_end])
        })
}
