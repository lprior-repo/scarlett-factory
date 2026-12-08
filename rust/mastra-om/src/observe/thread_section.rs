//! `replaceOrAppendThreadSection` (`@mastra/memory` dist `src-CHDmfrJu.js:34024`): the resource-scope
//! splice that replaces one thread's `<thread id="…">` section in the observations text when its
//! `Date:` group already exists, and appends it otherwise.
//!
//! The dist's two regexes are hand-matched, as the JavaScript matches them: `/<thread id="([^"]+)">/`
//! and `/Date:\s*([A-Za-z]+\s+\d+,\s+\d+)/`, each the leftmost match. The caller supplies the
//! separator the dist computes as `lastObservedAt ? createMessageBoundary(lastObservedAt) : "\n\n"`.

use super::js_text::{is_js_space, js_trim, js_trim_end};

const THREAD_OPEN_PREFIX: &str = "<thread id=\"";
const THREAD_CLOSE: &str = "</thread>";
const DATE_PREFIX: &str = "Date:";

/// `/<thread id="([^"]+)">/`, leftmost match: the id of the first start that is followed by a
/// non-empty run of non-quote characters, a quote and `>`. A failing start moves on to the next.
fn thread_id(section: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(offset) = section[from..].find(THREAD_OPEN_PREFIX) {
        let id_start = from + offset + THREAD_OPEN_PREFIX.len();
        if let Some(quote) = section[id_start..].find('"') {
            let id = &section[id_start..id_start + quote];
            if !id.is_empty() && section[id_start + quote + 1..].starts_with('>') {
                return Some(id);
            }
        }
        from = id_start;
    }
    None
}

/// `/Date:\s*([A-Za-z]+\s+\d+,\s+\d+)/`, leftmost match: the captured `Month Day, Year` text.
/// Every quantifier is deterministic (the classes are disjoint), so no backtracking is needed.
fn date_capture(section: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(offset) = section[from..].find(DATE_PREFIX) {
        let body = from + offset + DATE_PREFIX.len();
        if let Some(capture) = date_body(&section[body..]) {
            return Some(capture);
        }
        from = body;
    }
    None
}

/// The capture that `[A-Za-z]+\s+\d+,\s+\d+` matches at the start of `text` after its leading
/// `\s*`, or `None` when the pattern does not match there.
fn date_body(text: &str) -> Option<&str> {
    let start = text.trim_start_matches(is_js_space);
    let after_month = start.trim_start_matches(|ch: char| ch.is_ascii_alphabetic());
    let month_len = start.len() - after_month.len();
    let after_month_gap = after_month.trim_start_matches(is_js_space);
    if month_len == 0 || after_month_gap.len() == after_month.len() {
        return None;
    }
    let after_day = after_month_gap.trim_start_matches(|ch: char| ch.is_ascii_digit());
    if after_day.len() == after_month_gap.len() {
        return None;
    }
    let after_comma = after_day.strip_prefix(',')?;
    let after_year_gap = after_comma.trim_start_matches(is_js_space);
    if after_year_gap.len() == after_comma.len() {
        return None;
    }
    let after_year = after_year_gap.trim_start_matches(|ch: char| ch.is_ascii_digit());
    if after_year.len() == after_year_gap.len() {
        return None;
    }
    Some(&start[..start.len() - after_year.len()])
}

/// `replaceOrAppendThreadSection`. Empty `existing` yields `new_section` unchanged. When the new
/// section's id and date are found, and the existing section for that id already has the same
/// `Date:` group, the new section's observations are merged into it; the new section's content
/// starts after its first `Date:` line, or at its `<observation-group …>` if that comes first.
/// Otherwise the new section is appended after `separator`.
pub fn replace_or_append_thread_section(
    existing: &str,
    new_section: &str,
    separator: &str,
) -> String {
    if existing.is_empty() {
        return new_section.to_owned();
    }
    let append = || format!("{existing}{separator}{new_section}");
    let (Some(new_id), Some(new_date)) = (thread_id(new_section), date_capture(new_section)) else {
        return append();
    };
    let Some((start, end)) = existing_section(existing, new_id, new_date) else {
        return append();
    };
    let Some(date_idx) = new_section.find(DATE_PREFIX) else {
        return append();
    };
    let Some(date_line_end) = new_section[date_idx..].find('\n').map(|rel| date_idx + rel) else {
        return append();
    };
    let Some(new_close) = new_section.rfind(THREAD_CLOSE) else {
        return append();
    };
    let content_start = match new_section.find("<observation-group ") {
        Some(group_idx) if group_idx < date_idx => group_idx,
        _ => date_line_end + 1,
    };
    // `slice(start, end)` with `start > end` is empty in JavaScript.
    let new_observations = js_trim(new_section.get(content_start..new_close).unwrap_or(""));
    if new_observations.is_empty() {
        return append();
    }
    let existing_body = js_trim_end(&existing[start..end - THREAD_CLOSE.len()]);
    format!(
        "{}{existing_body}\n{new_observations}\n{THREAD_CLOSE}{}",
        &existing[..start],
        &existing[end..]
    )
}

/// The byte range of `existing`'s `<thread id="…">…</thread>` section for `id`, when the section
/// contains `Date: <date>` (with or without the space after the colon).
fn existing_section(existing: &str, id: &str, date: &str) -> Option<(usize, usize)> {
    let start = existing.find(&format!("<thread id=\"{id}\">"))?;
    let close = existing[start..].find(THREAD_CLOSE)?;
    let end = start + close + THREAD_CLOSE.len();
    let section = &existing[start..end];
    let spaced = format!("Date: {date}");
    let tight = format!("Date:{date}");
    (section.contains(&spaced) || section.contains(&tight)).then_some((start, end))
}
