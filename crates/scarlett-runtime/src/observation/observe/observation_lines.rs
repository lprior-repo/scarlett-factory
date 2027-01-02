use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use super::js_text::{is_js_space, js_trim, safe_slice_units, utf16_len};

pub const MAX_OBSERVATION_LINE_UNITS: usize = 10_000;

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

struct ObservationTime {
    hour: u32,
    hour_digits: usize,
    minute: u32,
    pm: Option<bool>,
}

fn token_end(text: &str) -> usize {
    match text.find(is_js_space) {
        Some(end) => end,
        None => text.len(),
    }
}

fn observation_time(line: &str) -> Option<ObservationTime> {
    let rest = line.strip_prefix(['*', '-'])?;
    let after_bullet = rest.trim_start_matches(is_js_space);
    if after_bullet.len() == rest.len() {
        return None;
    }
    let token = token_end(after_bullet);
    if token > 0 {
        let Some(after_token) = after_bullet.get(token..) else {
            return None;
        };
        let spaced = after_token.trim_start_matches(is_js_space);
        if spaced.len() < after_token.len()
            && let Some(time) = spaced.strip_prefix('(').and_then(time_body)
        {
            return Some(time);
        }
    }
    time_body(after_bullet.strip_prefix('(')?)
}

fn time_body(text: &str) -> Option<ObservationTime> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count().min(2);
    if digits == 0 {
        return None;
    }
    let hour = text
        .get(..digits)?
        .bytes()
        .fold(0u32, |acc, byte| acc * 10 + u32::from(byte - b'0'));
    let rest = text.get(digits..)?.strip_prefix(':')?;
    let minute_digits = rest.get(..2)?;
    if !minute_digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let minute = minute_digits
        .bytes()
        .fold(0u32, |acc, byte| acc * 10 + u32::from(byte - b'0'));
    let rest = rest.get(2..)?.trim_start_matches(is_js_space);
    let (pm, rest) = match rest.chars().next() {
        Some(marker @ ('A' | 'a' | 'P' | 'p')) => {
            (Some(matches!(marker, 'P' | 'p')), rest.get(1..)?)
        }
        _ => (None, rest),
    };
    let rest = match rest.strip_prefix('.') {
        Some(stripped) => stripped,
        None => rest,
    };
    let rest = match rest.chars().next() {
        Some('M' | 'm') => {
            let after_m = rest.get(1..)?;
            match after_m.strip_prefix('.') {
                Some(stripped) => stripped,
                None => after_m,
            }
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

struct DateGroup<'a> {
    header: Vec<&'a str>,
    items: Vec<Vec<&'a str>>,
    trailing: Vec<&'a str>,
    sortable: bool,
}

fn is_date_line(line: &str) -> bool {
    line.trim_start_matches(is_js_space)
        .strip_prefix("Date:")
        .is_some_and(|rest| rest.starts_with(is_js_space))
}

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
