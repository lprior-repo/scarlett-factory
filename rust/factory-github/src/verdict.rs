//! Review verdict detection on the first meaningful line of a comment body.

use crate::js::{is_js_whitespace, js_trim};

/// Actor-attribution line the Platform proxy prepends: `> Opened by <actor>`.
fn is_actor_attribution(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('>') else {
        return false;
    };
    let Some(rest) = rest
        .trim_start_matches(is_js_whitespace)
        .strip_prefix("Opened by")
    else {
        return false;
    };
    let actor = rest.trim_start_matches(is_js_whitespace);
    rest.len() > actor.len() && !actor.is_empty() && !actor.contains(is_js_whitespace)
}

/// Normalized first meaningful line: markdown punctuation and whitespace runs collapse to one space.
pub fn normalized_verdict_line(body: Option<&str>) -> Option<String> {
    let lines: Vec<&str> = body?
        .split('\n')
        .map(js_trim)
        .filter(|line| !line.is_empty())
        .collect();
    let first = match lines.first() {
        Some(line) if is_actor_attribution(line) => lines.get(1)?,
        Some(line) => line,
        None => return None,
    };
    let mut collapsed = String::with_capacity(first.len());
    let mut in_run = false;
    for character in first.chars() {
        if matches!(character, '*' | '_' | '`' | '#' | '>') || is_js_whitespace(character) {
            if !in_run {
                collapsed.push(' ');
                in_run = true;
            }
        } else {
            collapsed.push(character);
            in_run = false;
        }
    }
    Some(js_trim(&collapsed).to_lowercase())
}

/// Whether the body's verdict line is `Verdict: request changes` (or `changes requested`).
pub fn requests_changes_verdict(body: Option<&str>) -> bool {
    let Some(normalized) = normalized_verdict_line(body) else {
        return false;
    };
    let Some(rest) = normalized.strip_prefix("verdict:") else {
        return false;
    };
    let verdict = rest.strip_prefix(' ').unwrap_or(rest);
    verdict == "request changes" || verdict == "changes requested"
}
