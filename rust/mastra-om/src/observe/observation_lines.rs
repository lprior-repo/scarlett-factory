//! Observation-line helpers of `@mastra/memory` (`dist/src-CHDmfrJu.js:27665-27760`):
//! `collapseBoundedLineRuns`, `sanitizeObservationLines`, `observationMinutes` and
//! `sortObservationsByTime`. Lengths are UTF-16 code units, as JavaScript `String.length` counts.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use super::js_text::{is_js_space, js_trim, safe_slice_units, utf16_len};

/// `MAX_OBSERVATION_LINE_CHARS` (`dist/src-CHDmfrJu.js:27681`).
pub const MAX_OBSERVATION_LINE_UNITS: usize = 10_000;

/// Collapse runs of identical lines that are the line's only run and fit one maximum-length line
/// (`collapseBoundedLineRuns`, `dist/src-CHDmfrJu.js:27665`).
pub fn collapse_bounded_line_runs<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let mut runs: Vec<(&str, usize)> = Vec::new();
    for &line in lines {
        match runs.last_mut() {
            Some((last, count)) if *last == line => *count += 1,
            _ => runs.push((line, 1)),
        }
    }
    let mut runs_per_line: HashMap<&str, usize> = HashMap::new();
    for &(line, _) in &runs {
        *runs_per_line.entry(line).or_insert(0) += 1;
    }
    let mut result = Vec::new();
    for (line, count) in runs {
        let single_run = runs_per_line.get(line) == Some(&1);
        let collapse = single_run && count * (utf16_len(line) + 1) <= MAX_OBSERVATION_LINE_UNITS;
        let copies = if collapse { 1 } else { count };
        result.extend(std::iter::repeat_n(line, copies));
    }
    result
}

/// `sanitizeObservationLines` (`dist/src-CHDmfrJu.js:27687`): cut each line over the maximum to
/// `safeSlice(line, 1e4) + " … [truncated]"`.
pub fn sanitize_observation_lines(observations: &str) -> Cow<'_, str> {
    if observations
        .split('\n')
        .all(|line| utf16_len(line) <= MAX_OBSERVATION_LINE_UNITS)
    {
        return Cow::Borrowed(observations);
    }
    let lines: Vec<String> = observations
        .split('\n')
        .map(|line| {
            if utf16_len(line) > MAX_OBSERVATION_LINE_UNITS {
                format!(
                    "{} \u{2026} [truncated]",
                    safe_slice_units(line, MAX_OBSERVATION_LINE_UNITS)
                )
            } else {
                line.to_owned()
            }
        })
        .collect();
    Cow::Owned(lines.join("\n"))
}

/// The captures of `OBSERVATION_TIME` (`dist/src-CHDmfrJu.js:27697`).
struct ObservationTime {
    hour: u32,
    /// Written digit count of the hour: `/^[1-9]$/` and `/^(0\d|…)$/` test the text, not the value.
    hour_digits: usize,
    minute: u32,
    /// `Some(true)` for p/P, `Some(false)` for a/A, `None` when no marker was written.
    pm: Option<bool>,
}

/// Index of the first JS whitespace character, or the length when there is none.
fn token_end(text: &str) -> usize {
    text.find(is_js_space).unwrap_or(text.len())
}

/// `^[*-]\s+(?:\S+\s+)?\((\d{1,2}):(\d{2})\s*([AaPp])?\.?(?:[Mm]\.?)?\)` on one line. The optional
/// leading token is deterministic: a non-space run can only be followed by a space, so the
/// token-then-`(` alternative is tried first and the bare `(` second, as the regex does.
fn observation_time(line: &str) -> Option<ObservationTime> {
    let rest = line.strip_prefix(['*', '-'])?;
    let after_bullet = rest.trim_start_matches(is_js_space);
    if after_bullet.len() == rest.len() {
        return None;
    }
    let token = token_end(after_bullet);
    if token > 0 {
        let after_token = &after_bullet[token..];
        let spaced = after_token.trim_start_matches(is_js_space);
        if spaced.len() < after_token.len()
            && let Some(time) = spaced.strip_prefix('(').and_then(time_body)
        {
            return Some(time);
        }
    }
    time_body(after_bullet.strip_prefix('(')?)
}

/// The text after `(` of `OBSERVATION_TIME`: `\d{1,2}:\d{2}\s*[AaPp]?\.?(?:[Mm]\.?)?\)`.
fn time_body(text: &str) -> Option<ObservationTime> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count().min(2);
    if digits == 0 {
        return None;
    }
    let hour = text[..digits]
        .bytes()
        .fold(0u32, |acc, byte| acc * 10 + u32::from(byte - b'0'));
    let rest = text[digits..].strip_prefix(':')?;
    let minute_digits = rest.get(..2)?;
    if !minute_digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let minute = minute_digits
        .bytes()
        .fold(0u32, |acc, byte| acc * 10 + u32::from(byte - b'0'));
    let rest = rest[2..].trim_start_matches(is_js_space);
    let (pm, rest) = match rest.chars().next() {
        Some(marker @ ('A' | 'a' | 'P' | 'p')) => (Some(matches!(marker, 'P' | 'p')), &rest[1..]),
        _ => (None, rest),
    };
    let rest = rest.strip_prefix('.').unwrap_or(rest);
    let rest = match rest.chars().next() {
        Some('M' | 'm') => {
            let after_m = &rest[1..];
            after_m.strip_prefix('.').unwrap_or(after_m)
        }
        _ => rest,
    };
    rest.starts_with(')').then_some(ObservationTime {
        hour,
        hour_digits: digits,
        minute,
        pm,
    })
}

/// `observationMinutes` (`dist/src-CHDmfrJu.js:27699`): minutes since midnight for each item, or
/// `None` when the times are missing or ambiguous.
fn observation_minutes(items: &[Vec<&str>]) -> Option<Vec<u32>> {
    let times = items
        .iter()
        .map(|item| item.first().and_then(|line| observation_time(line)))
        .collect::<Option<Vec<_>>>()?;
    let marked = times.iter().filter(|time| time.pm.is_some()).count();
    if marked > 0 && marked < times.len() {
        return None;
    }
    if marked == times.len() {
        return Some(
            times
                .iter()
                .map(|time| {
                    time.hour % 12 * 60 + if time.pm == Some(true) { 720 } else { 0 } + time.minute
                })
                .collect(),
        );
    }
    let twelve_hour = times
        .iter()
        .any(|time| time.hour_digits == 1 && (1..=9).contains(&time.hour));
    let twenty_four_hour = times.iter().any(|time| {
        time.hour_digits == 2
            && (time.hour < 10 || (13..=19).contains(&time.hour) || (20..=29).contains(&time.hour))
    });
    let distinct_hours: HashSet<(u32, usize)> = times
        .iter()
        .map(|time| (time.hour, time.hour_digits))
        .collect();
    if twelve_hour && (twenty_four_hour || distinct_hours.len() > 1) {
        return None;
    }
    Some(
        times
            .iter()
            .map(|time| time.hour * 60 + time.minute)
            .collect(),
    )
}

/// One `Date:` group of `sortObservationsByTime`: its header, the top-level items (each a bullet
/// line followed by its indented lines), blank lines waiting to be placed, and whether every item
/// was a bullet or indented continuation.
struct DateGroup<'a> {
    header: Vec<&'a str>,
    items: Vec<Vec<&'a str>>,
    trailing: Vec<&'a str>,
    sortable: bool,
}

/// `/^\s*Date:\s/` on one line.
fn is_date_line(line: &str) -> bool {
    line.trim_start_matches(is_js_space)
        .strip_prefix("Date:")
        .is_some_and(|rest| rest.starts_with(is_js_space))
}

/// `/^[*-]\s/` on one line.
fn is_bullet_line(line: &str) -> bool {
    line.strip_prefix(['*', '-'])
        .is_some_and(|rest| rest.starts_with(is_js_space))
}

fn flush_group<'a>(group: Option<DateGroup<'a>>, output: &mut Vec<&'a str>) {
    let Some(group) = group else {
        return;
    };
    let minutes = if group.sortable && group.items.len() > 1 {
        observation_minutes(&group.items)
    } else {
        None
    };
    output.extend(group.header);
    match minutes {
        Some(minutes) => {
            let mut ordered: Vec<(u32, Vec<&str>)> = minutes.into_iter().zip(group.items).collect();
            ordered.sort_by_key(|(minute, _)| *minute);
            for (_, item) in ordered {
                output.extend(item);
            }
        }
        None => {
            for item in group.items {
                output.extend(item);
            }
        }
    }
    output.extend(group.trailing);
}

/// `sortObservationsByTime` (`dist/src-CHDmfrJu.js:27719`): put the top-level observations of each
/// `Date:` group in time order, keeping indented sub-items with their parent. Groups stay as
/// written when an observation has no time or the times are ambiguous.
pub fn sort_observations_by_time(observations: &str) -> String {
    if observations.is_empty() {
        return String::new();
    }
    let mut output: Vec<&str> = Vec::new();
    let mut group: Option<DateGroup<'_>> = None;
    for line in observations.split('\n') {
        if is_date_line(line) {
            flush_group(group.take(), &mut output);
            group = Some(DateGroup {
                header: vec![line],
                items: Vec::new(),
                trailing: Vec::new(),
                sortable: true,
            });
            continue;
        }
        let Some(current) = group.as_mut() else {
            output.push(line);
            continue;
        };
        if is_bullet_line(line) {
            if let Some(last) = current.items.last_mut() {
                last.append(&mut current.trailing);
            }
            current.trailing.clear();
            current.items.push(vec![line]);
        } else if current.items.is_empty() {
            current.header.push(line);
        } else if js_trim(line).is_empty() {
            current.trailing.push(line);
        } else {
            if !line.starts_with(is_js_space) {
                current.sortable = false;
            }
            if let Some(last) = current.items.last_mut() {
                last.append(&mut current.trailing);
                last.push(line);
            }
            current.trailing.clear();
        }
    }
    flush_group(group.take(), &mut output);
    output.join("\n")
}
