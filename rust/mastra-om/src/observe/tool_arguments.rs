//! Observer tool-argument formatting. Port of `formatToolArgumentsForObserver` and
//! `formatObserverToolArguments` in `@mastra/memory` (`dist/src-CHDmfrJu.js:25975-26324`, `27189`).
//!
//! Lengths are UTF-16 code units, as in the dist. Two dist branches cannot be reached from a
//! `serde_json::Value` tree and are not ported: `[circular]` (a tree has no cycles) and the
//! `[hole]`/`[unreadable]` entries (JSON arrays have no holes and every member reads). Strings are
//! valid UTF-8, so `sanitizeSurrogates` is the identity.

use std::collections::VecDeque;

use mastra_memory::om::tokens::estimate_token_count;
use serde_json::{Map, Number, Value};

use super::js_text::{js_number_text, safe_slice_units, utf16_len};
use super::observer_truncate::maybe_truncate;

const MAX_TOKENS: u64 = 2_000;
const INLINE_STRING_MAX_CHARS: usize = 160;
const MAX_DEPTH: usize = 5;
const MAX_ENTRIES_PER_CONTAINER: usize = 20;
const MAX_OUTLINE_ENTRIES: usize = 100;
const MAX_PATH_CHARS: usize = 160;
const PATH_HEAD_UNITS: usize = 50;
const PATH_TAIL_UNITS: usize = 60;
/// `Infinity` in the dist: the structure-limit marker sorts after every real depth.
const STRUCTURE_MARKER_DEPTH: usize = usize::MAX;
/// `maxCharacters` absent (`undefined` or `0` in the dist) is `Infinity` there.
const UNBOUNDED_CHARACTERS: usize = usize::MAX;
const ELLIPSIS: &str = "\u{2026}";
const OMITTED_FIELDS_MARKER: &str = "... [additional argument fields omitted by size limit]";
const OMITTED_STRUCTURE_MARKER: &str = "... [additional nested entries omitted by structure limit]";
const PREVIEW_HEADER: &str = "Large string previews (size-limited):";

#[derive(Clone, Copy)]
struct Limits {
    max_tokens: u64,
    max_characters: usize,
}

impl Limits {
    fn fits(self, text: &str) -> bool {
        utf16_len(text) <= self.max_characters && estimate_token_count(text) <= self.max_tokens
    }
}

struct OutlineEntry {
    text: String,
    depth: usize,
}

struct Pending<'a> {
    path: String,
    value: &'a Value,
    depth: usize,
}

enum Key<'a> {
    Index(usize),
    Name(&'a str),
}

/// `formatObserverToolArguments(args, maxCharacters)`. `args: None` is the dist's `undefined`.
/// A zero limit means unbounded, as `maxCharacters || undefined` does in the dist.
pub fn format_observer_tool_arguments(
    args: Option<&Value>,
    max_characters: Option<usize>,
) -> String {
    match args {
        None => maybe_truncate("[arguments unavailable]", max_characters).into_owned(),
        Some(value) => {
            let limit = max_characters
                .filter(|&n| n > 0)
                .unwrap_or(UNBOUNDED_CHARACTERS);
            format_tool_arguments(value, limit)
        }
    }
}

fn format_tool_arguments(value: &Value, max_characters: usize) -> String {
    let limits = Limits {
        max_tokens: MAX_TOKENS,
        max_characters,
    };
    match value {
        Value::Array(_) | Value::Object(_) => format_container(value, limits),
        Value::String(text) if utf16_len(text) > INLINE_STRING_MAX_CHARS => {
            format_root_string(text, limits)
        }
        _ => fit_or_ellipsis(format_scalar(value), limits),
    }
}

fn format_root_string(text: &str, limits: Limits) -> String {
    let summary = format!(
        "<string, {} characters; preview size-limited>",
        utf16_len(text)
    );
    if let Some(rendered) = append_within_budget(
        &summary,
        &format_preview("preview", text, limits, &summary),
        limits,
    ) {
        return rendered;
    }
    if limits.fits(&summary) {
        return summary;
    }
    ellipsis_or_empty(limits)
}

fn fit_or_ellipsis(text: String, limits: Limits) -> String {
    if limits.fits(&text) {
        text
    } else {
        ellipsis_or_empty(limits)
    }
}

fn ellipsis_or_empty(limits: Limits) -> String {
    if limits.fits(ELLIPSIS) {
        ELLIPSIS.to_owned()
    } else {
        String::new()
    }
}

/// `formatPrimitive`. Containers never reach it in the dist; they are summarised here only so the
/// match stays total.
fn format_scalar(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => format_number(number),
        Value::String(_) => value.to_string(),
        Value::Array(_) | Value::Object(_) => container_summary(value),
    }
}

/// Serde integers always convert to `f64`; a float `-0.0` keeps its sign as `Object.is(v, -0)` does.
fn format_number(number: &Number) -> String {
    let value = number.as_f64().unwrap_or(f64::NAN);
    if value == 0.0 && value.is_sign_negative() {
        "-0".to_owned()
    } else {
        js_number_text(value)
    }
}

fn container_summary(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let noun = if items.len() == 1 { "item" } else { "items" };
            format!("<array, {} {noun}>", items.len())
        }
        _ => "<object>".to_owned(),
    }
}

/// `readEntries`: arrays show their first 20 items; objects show their first 20 keys in
/// `for..in` order. The flag reports whether anything was left out.
fn read_children(value: &Value) -> (Vec<(Key<'_>, &Value)>, bool) {
    match value {
        Value::Array(items) => {
            let shown = items.len().min(MAX_ENTRIES_PER_CONTAINER);
            let children = (0..shown)
                .map(|index| (Key::Index(index), &items[index]))
                .collect();
            (children, items.len() > shown)
        }
        Value::Object(map) => {
            let keys = enumeration_order(map);
            let has_more = keys.len() > MAX_ENTRIES_PER_CONTAINER;
            let children = keys
                .into_iter()
                .take(MAX_ENTRIES_PER_CONTAINER)
                .map(|key| (Key::Name(key), &map[key]))
                .collect();
            (children, has_more)
        }
        _ => (Vec::new(), false),
    }
}

/// V8 `for..in` order: array-index keys ascending, then other keys in insertion order.
fn enumeration_order(map: &Map<String, Value>) -> Vec<&str> {
    let mut indexed: Vec<(u32, &str)> = Vec::new();
    let mut named: Vec<&str> = Vec::new();
    for key in map.keys() {
        match array_index(key) {
            Some(index) => indexed.push((index, key.as_str())),
            None => named.push(key.as_str()),
        }
    }
    indexed.sort_unstable_by_key(|&(index, _)| index);
    indexed
        .into_iter()
        .map(|(_, key)| key)
        .chain(named)
        .collect()
}

/// Canonical array index: `0`, or digits without a leading zero, up to 2^32 - 2.
fn array_index(key: &str) -> Option<u32> {
    let digits = !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit());
    if !digits || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    key.parse::<u32>().ok().filter(|&index| index < u32::MAX)
}

/// `stablePathDigest`: FNV-1a over UTF-16 code units, as eight hex digits.
fn path_digest(path: &str) -> String {
    let mut hash: u32 = 2_166_136_261;
    for unit in path.encode_utf16() {
        hash = (hash ^ u32::from(unit)).wrapping_mul(16_777_619);
    }
    format!("{hash:08x}")
}

/// `safeTail`: the longest suffix of at most `units` UTF-16 code units that starts on a code point.
fn safe_tail(text: &str, units: usize) -> &str {
    let mut taken = 0usize;
    let mut start = text.len();
    for (index, ch) in text.char_indices().rev() {
        let next = taken + ch.len_utf16();
        if next > units {
            break;
        }
        taken = next;
        start = index;
    }
    &text[start..]
}

fn truncate_path(path: String) -> String {
    let len = utf16_len(&path);
    if len <= MAX_PATH_CHARS {
        return path;
    }
    let head = safe_slice_units(&path, PATH_HEAD_UNITS);
    let omitted = len - PATH_HEAD_UNITS - PATH_TAIL_UNITS;
    format!(
        "{head}\u{2026}[{omitted} chars; {}]\u{2026}{}",
        path_digest(&path),
        safe_tail(&path, PATH_TAIL_UNITS)
    )
}

fn array_path(parent: &str, index: usize) -> String {
    truncate_path(format!("{parent}[{index}]"))
}

fn object_path(parent: &str, key: &str) -> String {
    let segment = if is_identifier(key) {
        key.to_owned()
    } else {
        format!("[{}]", Value::String(key.to_owned()))
    };
    truncate_path(if parent.is_empty() {
        segment
    } else {
        format!("{parent}.{segment}")
    })
}

fn is_identifier(key: &str) -> bool {
    let mut bytes = key.bytes();
    matches!(bytes.next(), Some(b'A'..=b'Z' | b'a'..=b'z' | b'_' | b'$'))
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$')
}

fn indent_preview(value: &str) -> String {
    value
        .split('\n')
        .map(|line| format!("  | {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `formatPreview`: the longest prefix of `value` whose rendered block, after `prefix`, fits.
fn format_preview(path: &str, value: &str, limits: Limits, prefix: &str) -> String {
    let total = utf16_len(value);
    let marker = |visible: &str| {
        let omitted = total - utf16_len(visible);
        let note = if omitted > 0 {
            format!("\n  | ... [{omitted} characters omitted]")
        } else {
            String::new()
        };
        format!("{path}:\n{}{note}", indent_preview(visible))
    };
    let mut low: i64 = 0;
    let mut high = total as i64;
    let mut best = String::new();
    while low <= high {
        let mid = (low + high) / 2;
        let candidate = marker(safe_slice_units(value, mid as usize));
        let fits = if prefix.is_empty() {
            limits.fits(&candidate)
        } else {
            limits.fits(&format!("{prefix}\n{candidate}"))
        };
        if fits {
            best = candidate;
            low = mid + 1;
        } else {
            high = mid - 1;
        }
    }
    best
}

/// `appendWithinBudget`: `None` when the addition is empty or the joined text does not fit.
fn append_within_budget(base: &str, addition: &str, limits: Limits) -> Option<String> {
    if addition.is_empty() {
        return None;
    }
    let candidate = if base.is_empty() {
        addition.to_owned()
    } else {
        format!("{base}\n{addition}")
    };
    limits.fits(&candidate).then_some(candidate)
}

/// `joinEntries`: the selected lines in outline order, then the optional marker.
fn render_outline(entries: &[OutlineEntry], selected: &[usize], marker: Option<&str>) -> String {
    let mut lines: Vec<&str> = selected
        .iter()
        .map(|&index| entries[index].text.as_str())
        .collect();
    if let Some(marker) = marker {
        lines.push(marker);
    }
    lines.join("\n")
}

/// `selectOutlineEntries`: the whole outline if it fits, else the shallowest, smallest lines that
/// still fit beside an omission marker.
fn select_outline(entries: &[OutlineEntry], limits: Limits) -> String {
    let every: Vec<usize> = (0..entries.len()).collect();
    let all = render_outline(entries, &every, None);
    if limits.fits(&all) {
        return all;
    }
    let mut candidates = every;
    candidates.sort_by(|&a, &b| {
        let (left, right) = (&entries[a], &entries[b]);
        left.depth
            .cmp(&right.depth)
            .then_with(|| estimate_token_count(&left.text).cmp(&estimate_token_count(&right.text)))
            .then_with(|| utf16_len(&left.text).cmp(&utf16_len(&right.text)))
            .then_with(|| a.cmp(&b))
    });
    let mut selected: Vec<usize> = Vec::new();
    for candidate in candidates {
        let position = selected.binary_search(&candidate).unwrap_or_else(|at| at);
        selected.insert(position, candidate);
        if !limits.fits(&render_outline(
            entries,
            &selected,
            Some(OMITTED_FIELDS_MARKER),
        )) {
            selected.remove(position);
        }
    }
    let rendered = render_outline(entries, &selected, Some(OMITTED_FIELDS_MARKER));
    if limits.fits(&rendered) {
        return rendered;
    }
    if limits.fits(OMITTED_FIELDS_MARKER) {
        return OMITTED_FIELDS_MARKER.to_owned();
    }
    ellipsis_or_empty(limits)
}

/// Breadth-first structural outline of a container, then bounded previews of its large strings.
fn format_container<'a>(root: &'a Value, limits: Limits) -> String {
    let mut outline: Vec<OutlineEntry> = Vec::new();
    let mut previews: Vec<(String, &'a str)> = Vec::new();
    let mut pending: VecDeque<Pending<'a>> = VecDeque::from([Pending {
        path: String::new(),
        value: root,
        depth: 0,
    }]);
    let mut structural_limit = false;

    while outline.len() < MAX_OUTLINE_ENTRIES {
        let Some(current) = pending.pop_front() else {
            break;
        };
        let is_array = current.value.is_array();
        let subject = if current.path.is_empty() {
            "arguments"
        } else {
            current.path.as_str()
        };
        let (children, has_more) = read_children(current.value);
        if children.is_empty() && !has_more {
            let kind = if is_array { "array" } else { "object" };
            outline.push(OutlineEntry {
                text: format!("{subject}: [empty {kind}]"),
                depth: current.depth,
            });
            continue;
        }
        if has_more {
            let fallback = if is_array { "items" } else { "fields" };
            let name = if current.path.is_empty() {
                fallback
            } else {
                current.path.as_str()
            };
            outline.push(OutlineEntry {
                text: format!("{name}: ... [additional entries omitted]"),
                depth: current.depth,
            });
        }
        for (key, child) in children {
            if outline.len() >= MAX_OUTLINE_ENTRIES {
                structural_limit = true;
                break;
            }
            let path = match key {
                Key::Index(index) => array_path(&current.path, index),
                Key::Name(name) => object_path(&current.path, name),
            };
            match child {
                Value::String(text) if utf16_len(text) > INLINE_STRING_MAX_CHARS => {
                    outline.push(OutlineEntry {
                        text: format!(
                            "{path}: <string, {} characters; preview size-limited>",
                            utf16_len(text)
                        ),
                        depth: current.depth,
                    });
                    previews.push((path, text.as_str()));
                }
                Value::Array(_) | Value::Object(_) => {
                    let summary = container_summary(child);
                    if current.depth >= MAX_DEPTH {
                        outline.push(OutlineEntry {
                            text: format!("{path}: {summary} [max depth reached]"),
                            depth: current.depth,
                        });
                    } else {
                        outline.push(OutlineEntry {
                            text: format!("{path}: {summary}"),
                            depth: current.depth,
                        });
                        pending.push_back(Pending {
                            path,
                            value: child,
                            depth: current.depth + 1,
                        });
                    }
                }
                scalar => outline.push(OutlineEntry {
                    text: format!("{path}: {}", format_scalar(scalar)),
                    depth: current.depth,
                }),
            }
        }
    }
    if !pending.is_empty() || structural_limit {
        outline.push(OutlineEntry {
            text: OMITTED_STRUCTURE_MARKER.to_owned(),
            depth: STRUCTURE_MARKER_DEPTH,
        });
    }

    let rendered_outline = select_outline(&outline, limits);
    if previews.is_empty() {
        return rendered_outline;
    }
    let Some(mut rendered) = append_within_budget(&rendered_outline, PREVIEW_HEADER, limits) else {
        return rendered_outline;
    };
    let mut rendered_previews = 0usize;
    let mut omitted_previews = 0usize;
    let total_previews = previews.len();
    for (index, (path, value)) in previews.iter().enumerate() {
        let remaining_count = total_previews - index;
        let rendered_tokens = estimate_token_count(&rendered);
        let rendered_chars = utf16_len(&rendered) + 1;
        let remaining_tokens = limits.max_tokens.saturating_sub(rendered_tokens);
        let remaining_chars = limits.max_characters.saturating_sub(rendered_chars);
        let preview_limits = Limits {
            max_tokens: rendered_tokens + remaining_tokens / remaining_count as u64,
            max_characters: rendered_chars.saturating_add(remaining_chars / remaining_count),
        };
        let preview = format_preview(path, value, preview_limits, &rendered);
        let Some(with_preview) = append_within_budget(&rendered, &preview, limits) else {
            omitted_previews += 1;
            continue;
        };
        rendered = with_preview;
        rendered_previews += 1;
    }
    if rendered_previews == 0 {
        return rendered_outline;
    }
    if omitted_previews > 0 {
        let noun = if omitted_previews == 1 {
            "preview"
        } else {
            "previews"
        };
        let marker = format!("... [{omitted_previews} large string {noun} omitted]");
        rendered = append_within_budget(&rendered, &marker, limits).unwrap_or(rendered);
    }
    rendered
}
