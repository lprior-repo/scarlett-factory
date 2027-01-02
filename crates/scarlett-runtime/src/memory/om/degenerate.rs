use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::memory::js;

const MAX_OBSERVATION_LINE_CHARS: usize = 10_000;
const MIN_DUPLICATE_LINE_CHARS: usize = 24;
const WINDOW_SIZE: usize = 200;
const ELIGIBLE_LEN: usize = 2_000;
const TRUNCATED_MARKER: &str = " \u{2026} [truncated]";

const JS_SPACE_NO_NL: &str = r"\t\x{0B}\x{0C}\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

static TAG_LINE: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    let pattern = format!(r"^</?[A-Za-z][A-Za-z0-9_-]*(?:[{JS_SPACE_NO_NL}][^<>]*)?>$");
    Regex::new(&pattern)
});

static EPHEMERAL_ANCHOR: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
    let pattern =
        format!(r"(^|\n)([{JS_SPACE_NO_NL}]*)\[(O[0-9]+(?:-N[0-9]+)?)\][{JS_SPACE_NO_NL}]*");
    Regex::new(&pattern)
});

fn tag_line_matches(text: &str) -> bool {
    match TAG_LINE.as_ref() {
        Ok(regex) => regex.is_match(text),
        Err(_) => false,
    }
}

pub fn strip_ephemeral_anchor_ids(observations: &str) -> Cow<'_, str> {
    match EPHEMERAL_ANCHOR.as_ref() {
        Ok(regex) => regex.replace_all(observations, "${1}${2}"),
        Err(_) => Cow::Borrowed(observations),
    }
}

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

struct WindowScan<'a> {
    total_windows: usize,
    duplicate_windows: usize,
    top_window: &'a [u16],
    top_window_count: usize,
}

fn scan_windows(units: &[u16]) -> WindowScan<'_> {
    let step = (units.len() / 50).max(1);
    let starts = (0..units.len()).step_by(step);
    let mut seen: HashMap<&[u16], usize> = HashMap::new();
    let mut scan = WindowScan {
        total_windows: 0,
        duplicate_windows: 0,
        top_window: &[],
        top_window_count: 0,
    };
    for start in starts {
        let Some(end) = start.checked_add(WINDOW_SIZE) else {
            break;
        };
        let Some(window) = units.get(start..end) else {
            break;
        };
        scan.total_windows += 1;
        let count = seen.entry(window).or_insert(0);
        *count += 1;
        let count = *count;
        if count > 1 {
            scan.duplicate_windows += 1;
        }
        if count > scan.top_window_count {
            scan.top_window_count = count;
            scan.top_window = window;
        }
    }
    scan
}

fn count_as_f64(value: usize) -> Option<f64> {
    match u32::try_from(value) {
        Ok(value) => Some(f64::from(value)),
        Err(_) => None,
    }
}

fn ratio_exceeds(part: usize, whole: usize, threshold: f64) -> bool {
    let (Some(part), Some(whole)) = (count_as_f64(part), count_as_f64(whole)) else {
        return true;
    };
    whole > 0.0 && part / whole > threshold
}

fn count_lines(lines: &[&str]) -> (usize, usize) {
    let mut seen_lines: HashMap<&str, usize> = HashMap::new();
    let mut duplicate_lines = 0_usize;
    let mut total_counted_lines = 0_usize;
    for line in lines {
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
    (total_counted_lines, duplicate_lines)
}

fn short_line_run_fired(lines: &[&str]) -> bool {
    let mut fired = false;
    let mut short_counts: HashMap<&str, (usize, i64)> = HashMap::new();
    for line in lines {
        let trimmed = js::trim(line);
        if trimmed.is_empty() {
            continue;
        }
        if js::utf16_len(trimmed) >= MIN_DUPLICATE_LINE_CHARS {
            if run_exceeds_budget(&short_counts) {
                fired = true;
            }
            short_counts.clear();
            continue;
        }
        if tag_line_matches(trimmed) || trimmed.starts_with("Date:") {
            continue;
        }
        let entry = short_counts.entry(trimmed).or_insert((0, 0));
        entry.0 += 1;
        match i64::try_from(js::utf16_len(line)) {
            Ok(width) => entry.1 += width + 1,
            Err(_) => {
                fired = true;
                short_counts.clear();
            }
        }
    }
    fired || run_exceeds_budget(&short_counts)
}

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
    let scan = scan_windows(&units);
    let window_fired = units.len() >= ELIGIBLE_LEN
        && scan.total_windows > 5
        && ratio_exceeds(scan.duplicate_windows, scan.total_windows, 0.4);
    let (total_counted_lines, duplicate_lines) = count_lines(&lines);
    let line_fired =
        total_counted_lines >= 20 && ratio_exceeds(duplicate_lines, total_counted_lines, 0.5);
    let short_line_fired = short_line_run_fired(&lines);
    let eligible = js::utf16_len(text) >= ELIGIBLE_LEN;
    Analysis {
        window_text,
        total_windows: scan.total_windows,
        duplicate_windows: scan.duplicate_windows,
        top_window: scan.top_window.to_vec(),
        top_window_count: scan.top_window_count,
        total_counted_lines,
        duplicate_lines,
        window_fired: eligible && window_fired,
        line_fired: eligible && line_fired,
        short_line_fired: eligible && short_line_fired,
    }
}

fn run_exceeds_budget(counts: &HashMap<&str, (usize, i64)>) -> bool {
    let repeated_chars: i64 = counts
        .values()
        .filter(|(count, _)| *count > 1)
        .map(|(_, chars)| *chars)
        .sum();
    match i64::try_from(MAX_OBSERVATION_LINE_CHARS) {
        Ok(budget) => repeated_chars - 1 > budget,
        Err(_) => true,
    }
}

pub fn detect_degenerate_repetition(text: &str) -> bool {
    if text.is_empty() || js::utf16_len(text) < ELIGIBLE_LEN {
        return false;
    }
    let analysis = analyze_degenerate_repetition(text);
    analysis.window_fired || analysis.line_fired || analysis.short_line_fired
}

fn prefix_within_utf16(text: &str, max: usize) -> &str {
    let mut units = 0_usize;
    for (index, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if units + width > max {
            let Some(prefix) = text.get(..index) else {
                return text;
            };
            return prefix;
        }
        units += width;
    }
    text
}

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
