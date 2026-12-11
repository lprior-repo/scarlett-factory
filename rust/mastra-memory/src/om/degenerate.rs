//! Degenerate-repetition detection and observation-text sanitizing ported from `@mastra/memory`
//! (`dist/src-CHDmfrJu.js`: `collapseBoundedLineRuns` 27665, `analyzeDegenerateRepetition` 27759,
//! `detectDegenerateRepetition` 27832, `sanitizeObservationLines` 27687, `stripEphemeralAnchorIds` 25455).
//!
//! Lengths are JavaScript UTF-16 code-unit counts, and windows are sliced over UTF-16 units, so the
//! duplicate-window statistics match the original exactly even for astral characters.
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::js;

const MAX_OBSERVATION_LINE_CHARS: usize = 10_000;
const MIN_DUPLICATE_LINE_CHARS: usize = 24;
const WINDOW_SIZE: usize = 200;
const ELIGIBLE_LEN: usize = 2_000;
const TRUNCATED_MARKER: &str = " \u{2026} [truncated]";

/// ECMAScript `\s` without the line feed, as a regex character-class body.
const JS_SPACE_NO_NL: &str = r"\t\x{0B}\x{0C}\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// `/^<\/?[A-Za-z][\w-]*(?:\s[^<>]*)?>$/` with JavaScript's ASCII `\w` and `\s`.
static TAG_LINE: LazyLock<Regex> = LazyLock::new(|| {
    let pattern = format!(r"^</?[A-Za-z][A-Za-z0-9_-]*(?:[{JS_SPACE_NO_NL}][^<>]*)?>$");
    match Regex::new(&pattern) {
        Ok(regex) => regex,
        Err(err) => unreachable!("invalid constant tag-line pattern: {err}"),
    }
});

/// `/(^|\n)([^\S\n]*)\[(O\d+(?:-N\d+)?)\][^\S\n]*/g`, with `\d` spelled as ASCII digits.
static EPHEMERAL_ANCHOR: LazyLock<Regex> = LazyLock::new(|| {
    let pattern =
        format!(r"(^|\n)([{JS_SPACE_NO_NL}]*)\[(O[0-9]+(?:-N[0-9]+)?)\][{JS_SPACE_NO_NL}]*");
    match Regex::new(&pattern) {
        Ok(regex) => regex,
        Err(err) => unreachable!("invalid constant anchor pattern: {err}"),
    }
});

/// Result of `analyzeDegenerateRepetition`. The three flags are already gated on the text being at
/// least 2000 UTF-16 units long, as in the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    pub window_text: String,
    pub total_windows: usize,
    pub duplicate_windows: usize,
    pub top_window: Vec<u16>,
    pub top_window_count: usize,
    pub total_counted_lines: usize,
    pub duplicate_lines: usize,
    pub window_fired: bool,
    pub line_fired: bool,
    pub short_line_fired: bool,
}

/// `collapseBoundedLineRuns`: a run of identical consecutive lines collapses to one line when that
/// line occurs in exactly one run and the run fits the line budget; otherwise the run is kept whole.
fn collapse_bounded_line_runs<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let mut runs: Vec<(&str, usize)> = Vec::new();
    for &line in lines {
        if let Some(last) = runs.last_mut()
            && last.0 == line
        {
            last.1 += 1;
            continue;
        }
        runs.push((line, 1));
    }
    let mut runs_per_line: HashMap<&str, usize> = HashMap::new();
    for &(line, _) in &runs {
        *runs_per_line.entry(line).or_insert(0) += 1;
    }
    let mut result = Vec::with_capacity(lines.len());
    for (line, count) in runs {
        let collapse = runs_per_line.get(line) == Some(&1)
            && count * (js::utf16_len(line) + 1) <= MAX_OBSERVATION_LINE_CHARS;
        let times = if collapse { 1 } else { count };
        result.extend(std::iter::repeat_n(line, times));
    }
    result
}

/// `analyzeDegenerateRepetition`.
pub fn analyze_degenerate_repetition(text: &str) -> Analysis {
    let raw: Vec<&str> = text.split('\n').collect();
    let lines = collapse_bounded_line_runs(&raw);

    let window_lines: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| {
            js::utf16_len(js::trim(line)) >= MIN_DUPLICATE_LINE_CHARS
                && js::utf16_len(line) <= MAX_OBSERVATION_LINE_CHARS
        })
        .collect();
    let window_text = window_lines.join("\n");
    let units: Vec<u16> = window_text.encode_utf16().collect();

    let step = (units.len() / 50).max(1);
    let mut seen: HashMap<&[u16], usize> = HashMap::new();
    let mut duplicate_windows = 0_usize;
    let mut total_windows = 0_usize;
    let mut top_window: &[u16] = &[];
    let mut top_window_count = 0_usize;
    let mut start = 0_usize;
    while start + WINDOW_SIZE <= units.len() {
        let window = &units[start..start + WINDOW_SIZE];
        total_windows += 1;
        let count = seen.entry(window).or_insert(0);
        *count += 1;
        let count = *count;
        if count > 1 {
            duplicate_windows += 1;
        }
        if count > top_window_count {
            top_window_count = count;
            top_window = window;
        }
        start += step;
    }
    let window_fired = units.len() >= ELIGIBLE_LEN
        && total_windows > 5
        && (duplicate_windows as f64) / (total_windows as f64) > 0.4;

    let mut seen_lines: HashMap<&str, usize> = HashMap::new();
    let mut duplicate_lines = 0_usize;
    let mut total_counted_lines = 0_usize;
    for line in &lines {
        let trimmed = js::trim(line);
        if js::utf16_len(trimmed) < MIN_DUPLICATE_LINE_CHARS {
            continue;
        }
        total_counted_lines += 1;
        let count = seen_lines.entry(trimmed).or_insert(0);
        *count += 1;
        if *count > 1 {
            duplicate_lines += 1;
        }
    }
    let line_fired =
        total_counted_lines >= 20 && (duplicate_lines as f64) / (total_counted_lines as f64) > 0.5;

    let mut short_line_fired = false;
    let mut short_counts: HashMap<&str, (usize, i64)> = HashMap::new();
    for line in &lines {
        let trimmed = js::trim(line);
        if trimmed.is_empty() {
            continue;
        }
        if js::utf16_len(trimmed) >= MIN_DUPLICATE_LINE_CHARS {
            if run_exceeds_budget(&short_counts) {
                short_line_fired = true;
            }
            short_counts.clear();
            continue;
        }
        if TAG_LINE.is_match(trimmed) || trimmed.starts_with("Date:") {
            continue;
        }
        let entry = short_counts.entry(trimmed).or_insert((0, 0));
        entry.0 += 1;
        entry.1 += js::utf16_len(line) as i64 + 1;
    }
    if run_exceeds_budget(&short_counts) {
        short_line_fired = true;
    }

    let eligible = js::utf16_len(text) >= ELIGIBLE_LEN;
    Analysis {
        window_text,
        total_windows,
        duplicate_windows,
        top_window: top_window.to_vec(),
        top_window_count,
        total_counted_lines,
        duplicate_lines,
        window_fired: eligible && window_fired,
        line_fired: eligible && line_fired,
        short_line_fired: eligible && short_line_fired,
    }
}

/// The short-line run budget: repeated short-line characters, less one, must not exceed the line cap.
fn run_exceeds_budget(counts: &HashMap<&str, (usize, i64)>) -> bool {
    let repeated_chars: i64 = counts
        .values()
        .filter(|(count, _)| *count > 1)
        .map(|(_, chars)| *chars)
        .sum();
    repeated_chars - 1 > MAX_OBSERVATION_LINE_CHARS as i64
}

/// `detectDegenerateRepetition`: whether any of the three detectors fires.
pub fn detect_degenerate_repetition(text: &str) -> bool {
    if text.is_empty() || js::utf16_len(text) < ELIGIBLE_LEN {
        return false;
    }
    let analysis = analyze_degenerate_repetition(text);
    analysis.window_fired || analysis.line_fired || analysis.short_line_fired
}

/// The longest prefix of `text` whose UTF-16 length does not exceed `max`, never splitting a
/// surrogate pair. This is the original `safeSlice(line, max)`.
fn prefix_within_utf16(text: &str, max: usize) -> &str {
    let mut units = 0_usize;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max {
            return &text[..index];
        }
        units += width;
    }
    text
}

/// `sanitizeObservationLines`: truncates each line over the budget with the ` … [truncated]` marker.
pub fn sanitize_observation_lines(observations: &str) -> Cow<'_, str> {
    if !observations
        .split('\n')
        .any(|line| js::utf16_len(line) > MAX_OBSERVATION_LINE_CHARS)
    {
        return Cow::Borrowed(observations);
    }
    let mut out = String::with_capacity(observations.len());
    for (index, line) in observations.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if js::utf16_len(line) > MAX_OBSERVATION_LINE_CHARS {
            out.push_str(prefix_within_utf16(line, MAX_OBSERVATION_LINE_CHARS));
            out.push_str(TRUNCATED_MARKER);
        } else {
            out.push_str(line);
        }
    }
    Cow::Owned(out)
}

/// `stripEphemeralAnchorIds`: removes `[O1]` / `[O1-N2]` anchors that open a line.
pub fn strip_ephemeral_anchor_ids(observations: &str) -> Cow<'_, str> {
    EPHEMERAL_ANCHOR.replace_all(observations, "${1}${2}")
}
