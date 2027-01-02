use std::collections::HashMap;

use super::js_text::{f64_from_usize, is_js_space, js_trim, utf16_len};
use super::observation_lines::{
    MAX_OBSERVATION_LINE_UNITS, collapse_bounded_line_runs, sanitize_observation_lines,
};

const WINDOW_UNITS: usize = 200;
const WINDOW_SAMPLES: usize = 50;
const MIN_DUPLICATE_LINE_UNITS: usize = 24;
const MIN_ELIGIBLE_UNITS: usize = 2_000;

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
    let name_part = match inner.strip_prefix('/') {
        Some(rest) => rest,
        None => inner,
    };
    if !name_part
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic())
    {
        return false;
    }
    let Some(after_first) = name_part.get(1..) else {
        return false;
    };
    let after_name = after_first
        .trim_start_matches(|ch: char| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-');
    after_name.is_empty() || after_name.starts_with(is_js_space)
}

fn run_exceeds_budget(counts: &HashMap<&str, (usize, usize)>) -> bool {
    let repeated: usize = counts
        .values()
        .filter(|entry| entry.0 > 1)
        .map(|entry| entry.1)
        .sum();
    repeated > MAX_OBSERVATION_LINE_UNITS + 1
}

struct WindowAnalysis {
    total_windows: usize,
    duplicate_windows: usize,
    top_window: Vec<u16>,
    top_window_count: usize,
}

fn analyze_windows(window_text: &[u16], step: usize) -> WindowAnalysis {
    let mut seen_windows: HashMap<&[u16], usize> = HashMap::new();
    let mut total_windows = 0usize;
    let mut duplicate_windows = 0usize;
    let mut top_window: &[u16] = &[];
    let mut top_window_count = 0usize;
    for start in (0..window_text.len()).step_by(step) {
        if start + WINDOW_UNITS > window_text.len() {
            break;
        }
        let Some(window) = window_text.get(start..start + WINDOW_UNITS) else {
            break;
        };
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
    }
    WindowAnalysis {
        total_windows,
        duplicate_windows,
        top_window: top_window.to_vec(),
        top_window_count,
    }
}

fn count_duplicate_lines(lines: &[&str]) -> (usize, usize) {
    let mut seen_lines: HashMap<&str, usize> = HashMap::new();
    let mut total_counted_lines = 0usize;
    let mut duplicate_lines = 0usize;
    for line in lines {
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
    (total_counted_lines, duplicate_lines)
}

fn short_lines_exceed_budget(lines: &[&str]) -> bool {
    let mut short_line_fired = false;
    let mut short_counts: HashMap<&str, (usize, usize)> = HashMap::new();
    for line in lines {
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
    short_line_fired | run_exceeds_budget(&short_counts)
}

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
    let windows = analyze_windows(&window_text, step);
    let (total_counted_lines, duplicate_lines) = count_duplicate_lines(&lines);
    let short_line_fired = short_lines_exceed_budget(&lines);

    let eligible = utf16_len(text) >= MIN_ELIGIBLE_UNITS;
    let window_ratio =
        f64_from_usize(windows.duplicate_windows) / f64_from_usize(windows.total_windows);
    let line_ratio = f64_from_usize(duplicate_lines) / f64_from_usize(total_counted_lines);
    Analysis {
        window_text_units: window_text.len(),
        total_windows: windows.total_windows,
        duplicate_windows: windows.duplicate_windows,
        top_window: windows.top_window,
        top_window_count: windows.top_window_count,
        total_counted_lines,
        duplicate_lines,
        window_fired: eligible
            && window_text.len() >= MIN_ELIGIBLE_UNITS
            && windows.total_windows > 5
            && window_ratio > 0.4,
        line_fired: eligible && total_counted_lines >= 20 && line_ratio > 0.5,
        short_line_fired: eligible && short_line_fired,
    }
}

pub fn detect_degenerate_repetition(text: &str) -> bool {
    if utf16_len(text) < MIN_ELIGIBLE_UNITS {
        return false;
    }
    let analysis = analyze(text);
    analysis.window_fired || analysis.line_fired || analysis.short_line_fired
}

fn push_unit(out: &mut String, unit: u16) {
    match char::from_u32(u32::from(unit)) {
        Some(ch) => out.push(ch),
        None => out.push(char::REPLACEMENT_CHARACTER),
    }
}

fn json_string_units(units: &[u16]) -> String {
    let mut out = String::with_capacity(units.len() + 2);
    out.push('"');
    let mut index = 0usize;
    for _ in 0..units.len() {
        let Some(&unit) = units.get(index) else {
            break;
        };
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
                    match char::from_u32(code) {
                        Some(ch) => out.push(ch),
                        None => out.push(char::REPLACEMENT_CHARACTER),
                    }
                }
                _ => out.push_str(&format!("\\u{unit:04x}")),
            },
            0xdc00..=0xdfff => out.push_str(&format!("\\u{unit:04x}")),
            _ => push_unit(&mut out, unit),
        }
    }
    out.push('"');
    out
}

fn to_fixed_2(value: f64) -> String {
    let exact = format!("{value:.40}");
    let is_tie = exact
        .split_once('.')
        .and_then(|(_, fraction)| fraction.as_bytes().get(2..))
        .is_some_and(|digits| {
            digits.first() == Some(&b'5')
                && match digits.get(1..) {
                    Some(rest) => rest.iter().all(|&b| b == b'0'),
                    None => false,
                }
        });
    if is_tie {
        let lower = (value * 100.0).floor();
        return format!("{:.2}", (lower + 1.0) / 100.0);
    }
    format!("{value:.2}")
}

fn ratio(count: usize, total: usize) -> String {
    if total > 0 {
        to_fixed_2(f64_from_usize(count) / f64_from_usize(total))
    } else {
        "n/a".to_owned()
    }
}

fn fired_strategy(analysis: &Analysis) -> String {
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
    if fired.is_empty() {
        "none".to_owned()
    } else {
        fired.join("+")
    }
}

fn push_snippet(parts: &mut Vec<String>, label: &str, units: Option<&[u16]>) {
    let snippet = match units {
        Some(units) => units,
        None => &[],
    };
    parts.push(format!("{label}={}", json_string_units(snippet)));
}

pub fn describe_degenerate_output(text: &str) -> String {
    const SNIPPET_UNITS: usize = 400;
    let analysis = analyze(&sanitize_observation_lines(text));
    let longest_line = match text.split('\n').map(utf16_len).max() {
        Some(longest) => longest,
        None => 0,
    };
    let strategy = fired_strategy(&analysis);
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
    push_snippet(
        &mut parts,
        "head",
        units.get(..units.len().min(SNIPPET_UNITS)),
    );
    if units.len() > SNIPPET_UNITS * 2 {
        push_snippet(&mut parts, "tail", units.get(units.len() - SNIPPET_UNITS..));
    }
    parts.join(" ")
}
