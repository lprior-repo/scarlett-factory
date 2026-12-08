//! Degenerate-repetition gate of the observer (`dist/src-CHDmfrJu.js:27760-27880`):
//! `analyzeDegenerateRepetition` and `detectDegenerateRepetition`. Windows are sampled over
//! UTF-16 code units, as the JavaScript `slice` does, so window keys can hold lone surrogates
//! exactly as in the original.

use std::collections::HashMap;

use super::js_text::{is_js_space, js_trim, utf16_len};
use super::observation_lines::{MAX_OBSERVATION_LINE_UNITS, collapse_bounded_line_runs};

/// `windowSize` in `analyzeDegenerateRepetition`.
const WINDOW_UNITS: usize = 200;
/// The window step is `max(1, floor(windowText.length / 50))`.
const WINDOW_SAMPLES: usize = 50;
/// `MIN_DUPLICATE_LINE_CHARS` (`dist/src-CHDmfrJu.js:27685`).
const MIN_DUPLICATE_LINE_UNITS: usize = 24;
/// Texts shorter than this are never judged degenerate.
const MIN_ELIGIBLE_UNITS: usize = 2_000;

/// The fields of `analyzeDegenerateRepetition` that the detector and the diagnostic read.
pub struct Analysis {
    pub window_text_units: usize,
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

/// `/^<\/?[A-Za-z][\w-]*(?:\s[^<>]*)?>$/` on an already trimmed line.
fn is_tag_line(text: &str) -> bool {
    let Some(inner) = text
        .strip_prefix('<')
        .and_then(|rest| rest.strip_suffix('>'))
    else {
        return false;
    };
    if inner.contains(['<', '>']) {
        return false;
    }
    let name_part = inner.strip_prefix('/').unwrap_or(inner);
    if !name_part
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic())
    {
        return false;
    }
    let after_name = name_part[1..]
        .trim_start_matches(|ch: char| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    after_name.is_empty() || after_name.starts_with(is_js_space)
}

/// `runExceedsBudget`: repeated short-line characters, less one, exceed one maximum line.
fn run_exceeds_budget(counts: &HashMap<&str, (usize, usize)>) -> bool {
    let repeated: usize = counts
        .values()
        .filter(|entry| entry.0 > 1)
        .map(|entry| entry.1)
        .sum();
    repeated > MAX_OBSERVATION_LINE_UNITS + 1
}

/// `analyzeDegenerateRepetition` (`dist/src-CHDmfrJu.js:27759`) on sanitized text.
pub fn analyze(text: &str) -> Analysis {
    let split: Vec<&str> = text.split('\n').collect();
    let lines = collapse_bounded_line_runs(&split);
    let kept: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| {
            utf16_len(js_trim(line)) >= MIN_DUPLICATE_LINE_UNITS
                && utf16_len(line) <= MAX_OBSERVATION_LINE_UNITS
        })
        .collect();
    let window_text: Vec<u16> = kept.join("\n").encode_utf16().collect();
    let step = (window_text.len() / WINDOW_SAMPLES).max(1);

    let mut seen_windows: HashMap<&[u16], usize> = HashMap::new();
    let mut total_windows = 0usize;
    let mut duplicate_windows = 0usize;
    let mut top_window: &[u16] = &[];
    let mut top_window_count = 0usize;
    let mut start = 0usize;
    while start + WINDOW_UNITS <= window_text.len() {
        let window = &window_text[start..start + WINDOW_UNITS];
        total_windows += 1;
        let count = seen_windows.entry(window).or_insert(0);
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

    let mut seen_lines: HashMap<&str, usize> = HashMap::new();
    let mut total_counted_lines = 0usize;
    let mut duplicate_lines = 0usize;
    for line in &lines {
        let trimmed = js_trim(line);
        if utf16_len(trimmed) < MIN_DUPLICATE_LINE_UNITS {
            continue;
        }
        total_counted_lines += 1;
        let count = seen_lines.entry(trimmed).or_insert(0);
        *count += 1;
        if *count > 1 {
            duplicate_lines += 1;
        }
    }

    let mut short_line_fired = false;
    let mut short_counts: HashMap<&str, (usize, usize)> = HashMap::new();
    for line in &lines {
        let trimmed = js_trim(line);
        if trimmed.is_empty() {
            continue;
        }
        if utf16_len(trimmed) >= MIN_DUPLICATE_LINE_UNITS {
            short_line_fired |= run_exceeds_budget(&short_counts);
            short_counts.clear();
            continue;
        }
        if is_tag_line(trimmed) || trimmed.starts_with("Date:") {
            continue;
        }
        let entry = short_counts.entry(trimmed).or_insert((0, 0));
        entry.0 += 1;
        entry.1 += utf16_len(line) + 1;
    }
    short_line_fired |= run_exceeds_budget(&short_counts);

    let eligible = utf16_len(text) >= MIN_ELIGIBLE_UNITS;
    let window_ratio = duplicate_windows as f64 / total_windows as f64;
    let line_ratio = duplicate_lines as f64 / total_counted_lines as f64;
    Analysis {
        window_text_units: window_text.len(),
        total_windows,
        duplicate_windows,
        top_window: top_window.to_vec(),
        top_window_count,
        total_counted_lines,
        duplicate_lines,
        window_fired: eligible
            && window_text.len() >= MIN_ELIGIBLE_UNITS
            && total_windows > 5
            && window_ratio > 0.4,
        line_fired: eligible && total_counted_lines >= 20 && line_ratio > 0.5,
        short_line_fired: eligible && short_line_fired,
    }
}

/// `detectDegenerateRepetition` (`dist/src-CHDmfrJu.js:27836`) on sanitized text.
pub fn detect_degenerate_repetition(text: &str) -> bool {
    if utf16_len(text) < MIN_ELIGIBLE_UNITS {
        return false;
    }
    let analysis = analyze(text);
    analysis.window_fired || analysis.line_fired || analysis.short_line_fired
}
