use std::collections::VecDeque;

use crate::memory::om::tokens::estimate_token_count;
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
const STRUCTURE_MARKER_DEPTH: usize = usize::MAX;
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

pub fn format_observer_tool_arguments(
    args: Option<&Value>,
    max_characters: Option<usize>,
) -> String {
    match args {
        None => maybe_truncate("[arguments unavailable]", max_characters).into_owned(),
        Some(value) => {
            let limit = match max_characters.filter(|&n| n > 0) {
                Some(limit) => limit,
                None => UNBOUNDED_CHARACTERS,
            };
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

fn format_scalar(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => format_number(number),
        Value::String(_) => value.to_string(),
        Value::Array(_) | Value::Object(_) => container_summary(value),
    }
}

fn format_number(number: &Number) -> String {
    let value = match number.as_f64() {
        Some(value) => value,
        None => f64::NAN,
    };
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

fn read_children(value: &Value) -> (Vec<(Key<'_>, &Value)>, bool) {
    match value {
        Value::Array(items) => {
            let shown = items.len().min(MAX_ENTRIES_PER_CONTAINER);
            let children = items
                .iter()
                .take(shown)
                .enumerate()
                .map(|(index, value)| (Key::Index(index), value))
                .collect();
            (children, items.len() > shown)
        }
        Value::Object(map) => {
            let keys = enumeration_order(map);
            let has_more = keys.len() > MAX_ENTRIES_PER_CONTAINER;
            let children = keys
                .into_iter()
                .take(MAX_ENTRIES_PER_CONTAINER)
                .filter_map(|key| {
                    map.get_key_value(key)
                        .map(|(key, value)| (Key::Name(key), value))
                })
                .collect();
            (children, has_more)
        }
        _ => (Vec::new(), false),
    }
}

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

fn array_index(key: &str) -> Option<u32> {
    let digits = !key.is_empty() && key.bytes().all(|byte| byte.is_ascii_digit());
    if !digits || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    match key.parse::<u32>() {
        Ok(index) if index < u32::MAX => Some(index),
        _ => None,
    }
}

fn path_digest(path: &str) -> String {
    let mut hash: u32 = 2_166_136_261;
    for unit in path.encode_utf16() {
        hash = (hash ^ u32::from(unit)).wrapping_mul(16_777_619);
    }
    format!("{hash:08x}")
}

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
    match text.get(start..) {
        Some(tail) => tail,
        None => text,
    }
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
    let mut high = match i64::try_from(total) {
        Ok(high) => high,
        Err(_) => i64::MAX,
    };
    let mut best = String::new();
    for _ in 0..=i64::BITS {
        if low > high {
            break;
        }
        let mid = (low + high) / 2;
        let units = match usize::try_from(mid) {
            Ok(units) => units,
            Err(_) => usize::MAX,
        };
        let candidate = marker(safe_slice_units(value, units));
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

fn render_outline(entries: &[OutlineEntry], selected: &[usize], marker: Option<&str>) -> String {
    let mut lines: Vec<&str> = selected
        .iter()
        .filter_map(|&index| entries.get(index).map(|entry| entry.text.as_str()))
        .collect();
    if let Some(marker) = marker {
        lines.push(marker);
    }
    lines.join("\n")
}

fn select_outline(entries: &[OutlineEntry], limits: Limits) -> String {
    let every: Vec<usize> = (0..entries.len()).collect();
    let all = render_outline(entries, &every, None);
    if limits.fits(&all) {
        return all;
    }
    let mut candidates = every;
    candidates.sort_by(|&a, &b| {
        let left = entries.get(a);
        let right = entries.get(b);
        match (left, right) {
            (Some(left), Some(right)) => left
                .depth
                .cmp(&right.depth)
                .then_with(|| {
                    estimate_token_count(&left.text).cmp(&estimate_token_count(&right.text))
                })
                .then_with(|| utf16_len(&left.text).cmp(&utf16_len(&right.text)))
                .then_with(|| a.cmp(&b)),
            _ => a.cmp(&b),
        }
    });
    let mut selected: Vec<usize> = Vec::new();
    for candidate in candidates {
        let position = match selected.binary_search(&candidate) {
            Ok(position) | Err(position) => position,
        };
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

struct ContainerWalk<'a> {
    outline: Vec<OutlineEntry>,
    previews: Vec<(String, &'a str)>,
    pending: VecDeque<Pending<'a>>,
    structural_limit: bool,
}

impl<'a> ContainerWalk<'a> {
    fn new(root: &'a Value) -> Self {
        Self {
            outline: Vec::new(),
            previews: Vec::new(),
            pending: VecDeque::from([Pending {
                path: String::new(),
                value: root,
                depth: 0,
            }]),
            structural_limit: false,
        }
    }

    fn walk(&mut self) {
        for _ in 0..MAX_OUTLINE_ENTRIES {
            if self.outline.len() >= MAX_OUTLINE_ENTRIES {
                break;
            }
            let Some(current) = self.pending.pop_front() else {
                break;
            };
            self.visit(current);
        }
        if !self.pending.is_empty() || self.structural_limit {
            self.outline.push(OutlineEntry {
                text: OMITTED_STRUCTURE_MARKER.to_owned(),
                depth: STRUCTURE_MARKER_DEPTH,
            });
        }
    }

    fn visit(&mut self, current: Pending<'a>) {
        let is_array = current.value.is_array();
        let subject = if current.path.is_empty() {
            "arguments"
        } else {
            current.path.as_str()
        };
        let (children, has_more) = read_children(current.value);
        if children.is_empty() && !has_more {
            let kind = if is_array { "array" } else { "object" };
            self.outline.push(OutlineEntry {
                text: format!("{subject}: [empty {kind}]"),
                depth: current.depth,
            });
            return;
        }
        if has_more {
            let fallback = if is_array { "items" } else { "fields" };
            let name = if current.path.is_empty() {
                fallback
            } else {
                current.path.as_str()
            };
            self.outline.push(OutlineEntry {
                text: format!("{name}: ... [additional entries omitted]"),
                depth: current.depth,
            });
        }
        for (key, child) in children {
            if self.outline.len() >= MAX_OUTLINE_ENTRIES {
                self.structural_limit = true;
                break;
            }
            self.visit_child(&current, key, child);
        }
    }

    fn visit_child(&mut self, current: &Pending<'a>, key: Key<'_>, child: &'a Value) {
        let path = match key {
            Key::Index(index) => array_path(&current.path, index),
            Key::Name(name) => object_path(&current.path, name),
        };
        match child {
            Value::String(text) if utf16_len(text) > INLINE_STRING_MAX_CHARS => {
                self.outline.push(OutlineEntry {
                    text: format!(
                        "{path}: <string, {} characters; preview size-limited>",
                        utf16_len(text)
                    ),
                    depth: current.depth,
                });
                self.previews.push((path, text.as_str()));
            }
            Value::Array(_) | Value::Object(_) => {
                let summary = container_summary(child);
                if current.depth >= MAX_DEPTH {
                    self.outline.push(OutlineEntry {
                        text: format!("{path}: {summary} [max depth reached]"),
                        depth: current.depth,
                    });
                } else {
                    self.outline.push(OutlineEntry {
                        text: format!("{path}: {summary}"),
                        depth: current.depth,
                    });
                    self.pending.push_back(Pending {
                        path,
                        value: child,
                        depth: current.depth + 1,
                    });
                }
            }
            scalar => self.outline.push(OutlineEntry {
                text: format!("{path}: {}", format_scalar(scalar)),
                depth: current.depth,
            }),
        }
    }
}

fn preview_limits(rendered: &str, remaining_count: usize, limits: Limits) -> Limits {
    let rendered_tokens = estimate_token_count(rendered);
    let rendered_chars = utf16_len(rendered) + 1;
    let remaining_tokens = limits.max_tokens.saturating_sub(rendered_tokens);
    let remaining_chars = limits.max_characters.saturating_sub(rendered_chars);
    Limits {
        max_tokens: match u64::try_from(remaining_count) {
            Ok(count) => rendered_tokens + remaining_tokens / count,
            Err(_) => rendered_tokens,
        },
        max_characters: rendered_chars.saturating_add(remaining_chars / remaining_count),
    }
}

fn render_previews(
    rendered_outline: String,
    previews: &[(String, &str)],
    limits: Limits,
) -> String {
    let Some(mut rendered) = append_within_budget(&rendered_outline, PREVIEW_HEADER, limits) else {
        return rendered_outline;
    };
    let mut rendered_previews = 0usize;
    let mut omitted_previews = 0usize;
    let total_previews = previews.len();
    for (index, (path, value)) in previews.iter().enumerate() {
        let remaining_count = total_previews - index;
        let preview_limits = preview_limits(&rendered, remaining_count, limits);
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
        rendered = match append_within_budget(&rendered, &marker, limits) {
            Some(with_marker) => with_marker,
            None => rendered,
        };
    }
    rendered
}

fn format_container<'a>(root: &'a Value, limits: Limits) -> String {
    let mut walk = ContainerWalk::new(root);
    walk.walk();
    let rendered_outline = select_outline(&walk.outline, limits);
    if walk.previews.is_empty() {
        rendered_outline
    } else {
        render_previews(rendered_outline, &walk.previews, limits)
    }
}
