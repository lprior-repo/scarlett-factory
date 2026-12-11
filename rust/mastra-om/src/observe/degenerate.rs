//! Degenerate-repetition gate of the observer (`dist/src-CHDmfrJu.js:27760-27880`):
//! `analyzeDegenerateRepetition` and `detectDegenerateRepetition`. Windows are sampled over
//! UTF-16 code units, as the JavaScript `slice` does, so window keys can hold lone surrogates
//! exactly as in the original.

use std::collections::HashMap;

use super::js_text::{is_js_space, js_trim, utf16_len};
use super::observation_lines::{
    MAX_OBSERVATION_LINE_UNITS, collapse_bounded_line_runs, sanitize_observation_lines,
};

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

/// `JSON.stringify` of a UTF-16 string: lone surrogates escape as `\uXXXX` (lowercase), so the
/// snippets of a degenerate output survive a split pair the way the dist's log lines do.
fn json_string_units(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len() + 2);
    out.push('"');
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        index += 1;
        match unit {
            0x22 => out.push_str("\\\""),
            0x5c => out.push_str("\\\\"),
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            0x0a => out.push_str("\\n"),
            0x0d => out.push_str("\\r"),
            0x09 => out.push_str("\\t"),
            0x00..=0x1f => out.push_str(&format!("\\u{unit:04x}")),
            0xd800..=0xdbff => match units.get(index) {
                Some(&low) if (0xdc00..=0xdfff).contains(&low) => {
                    index += 1;
                    let code =
                        0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(low) - 0xdc00);
                    out.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
                }
                _ => out.push_str(&format!("\\u{unit:04x}")),
            },
            0xdc00..=0xdfff => out.push_str(&format!("\\u{unit:04x}")),
            _ => out.push(char::from_u32(u32::from(unit)).unwrap_or(char::REPLACEMENT_CHARACTER)),
        }
    }
    out.push('"');
    out
}

/// `Number.prototype.toFixed(2)` for a ratio in `[0, 1]`. An exact tie rounds to the larger
/// candidate, where Rust's formatter would round to even (`0.125` is `0.13` in JavaScript).
fn to_fixed_2(value: f64) -> String {
    let exact = format!("{value:.40}");
    let is_tie = exact
        .split_once('.')
        .and_then(|(_, fraction)| fraction.as_bytes().get(2..))
        .is_some_and(|digits| {
            digits.first() == Some(&b'5') && digits[1..].iter().all(|&b| b == b'0')
        });
    if is_tie {
        let lower = (value * 100.0).floor();
        return format!("{:.2}", (lower + 1.0) / 100.0);
    }
    format!("{value:.2}")
}

/// `describeDegenerateOutput` (`dist/src-CHDmfrJu.js:27850`): one diagnostic line for output the
/// detector flags. The analysis runs on the sanitized text; `length`, `longestLine` and the
/// snippets describe the raw output, with snippets sliced by UTF-16 code unit.
pub fn describe_degenerate_output(text: &str) -> String {
    const SNIPPET_UNITS: usize = 400;
    let analysis = analyze(&sanitize_observation_lines(text));
    let longest_line = text.split('\n').map(utf16_len).max().unwrap_or(0);
    let mut fired: Vec<&str> = Vec::new();
    if analysis.window_fired {
        fired.push("window");
    }
    if analysis.line_fired {
        fired.push("duplicateLines");
    }
    if analysis.short_line_fired {
        fired.push("shortLineLoop");
    }
    let strategy = if fired.is_empty() {
        "none".to_owned()
    } else {
        fired.join("+")
    };
    let ratio = |count: usize, total: usize| {
        if total > 0 {
            to_fixed_2(count as f64 / total as f64)
        } else {
            "n/a".to_owned()
        }
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut parts = vec![
        format!("strategy={strategy}"),
        format!("length={}", units.len()),
        format!("windowTextLength={}", analysis.window_text_units),
        format!("sampledWindows={}", analysis.total_windows),
        format!(
            "duplicateRatio={}",
            ratio(analysis.duplicate_windows, analysis.total_windows)
        ),
        format!(
            "duplicateLineRatio={}",
            ratio(analysis.duplicate_lines, analysis.total_counted_lines)
        ),
        format!("countedLines={}", analysis.total_counted_lines),
        format!("longestLine={longest_line}"),
        format!("topWindowCount={}", analysis.top_window_count),
    ];
    if analysis.top_window_count > 1 {
        parts.push(format!(
            "topWindow={}",
            json_string_units(&analysis.top_window)
        ));
    }
    parts.push(format!(
        "head={}",
        json_string_units(&units[..units.len().min(SNIPPET_UNITS)])
    ));
    if units.len() > SNIPPET_UNITS * 2 {
        parts.push(format!(
            "tail={}",
            json_string_units(&units[units.len() - SNIPPET_UNITS..])
        ));
    }
    parts.join(" ")
}
