//! Closing-reference grammar from Factory's `integrations/closing-references.ts`.

use std::{borrow::Cow, collections::HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    GitHub,
    GitLab,
}

/// Returns distinct positive safe-integer issue numbers in description order.
#[must_use]
pub fn closing_issue_numbers(text: Option<&str>, provider: Provider, repository: &str) -> Vec<u64> {
    let Some(text) = text.filter(|text| !text.is_empty()) else {
        return Vec::new();
    };
    let repository = if repository.is_ascii() {
        Cow::Borrowed(repository)
    } else {
        Cow::Owned(repository.to_lowercase())
    };
    let comments = remove_spans(text, |text, from| {
        let start = find_from(text, "<!--", from)?;
        let end = find_from(text, "-->", start + 4).map_or(text.len(), |close| close + 3);
        Some((start, end))
    });
    let fences = remove_fences(&comments);
    let prose = remove_spans(&fences, inline_span);
    let mut seen = HashSet::new();
    let mut numbers = Vec::new();
    let mut cursor = 0;
    while cursor < prose.len() {
        let Some(target) =
            keyword_tail(&prose, cursor, provider).and_then(|start| parse_target(&prose, start))
        else {
            cursor += 1;
            continue;
        };
        let mut target = target;
        loop {
            if (target.path.is_empty() || target.path.eq_ignore_ascii_case(&repository))
                && let Some(number) = target.number
                && seen.insert(number)
            {
                numbers.push(number);
            }
            cursor = target.end;
            if provider == Provider::GitHub {
                break;
            }
            let Some(next) = next_gitlab_target(&prose, cursor) else {
                break;
            };
            target = next;
        }
    }
    numbers
}

fn keyword_tail(text: &str, start: usize, provider: Provider) -> Option<usize> {
    let bytes = text.as_bytes();
    if start > 0
        && bytes
            .get(start - 1)
            .is_some_and(|&byte| word(byte) || matches!(byte, b'/' | b'#'))
    {
        return None;
    }
    let end = start
        + bytes
            .get(start..)?
            .iter()
            .take_while(|byte| byte.is_ascii_alphabetic())
            .count();
    let keyword = text.get(start..end)?;
    let core = [
        "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
    ];
    let gitlab = [
        "closing",
        "fixing",
        "resolving",
        "implement",
        "implements",
        "implemented",
        "implementing",
    ];
    if !core.iter().any(|form| keyword.eq_ignore_ascii_case(form))
        && !(provider == Provider::GitLab
            && gitlab.iter().any(|form| keyword.eq_ignore_ascii_case(form)))
    {
        return None;
    }
    let after_colon = end + usize::from(bytes.get(end) == Some(&b':'));
    let start = skip_whitespace(text, after_colon);
    (start > after_colon).then_some(start)
}

struct Target<'a> {
    path: &'a str,
    number: Option<u64>,
    end: usize,
}

fn parse_target(text: &str, start: usize) -> Option<Target<'_>> {
    let bytes = text.as_bytes();
    let mut hash = start;
    let mut slashes = 0;
    loop {
        let length = bytes
            .get(hash..)?
            .iter()
            .take_while(|&&byte| path_character(byte))
            .count();
        hash += length;
        if length == 0 && hash != start {
            return None;
        }
        if length != 0 && bytes.get(hash) == Some(&b'/') {
            hash += 1;
            slashes += 1;
        } else {
            break;
        }
    }
    if bytes.get(hash) != Some(&b'#') || (hash != start && slashes == 0) {
        return None;
    }
    let digits = hash + 1;
    let length = bytes
        .get(digits..)?
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let end = digits + length;
    // A malformed last target does not consume a preceding valid list prefix.
    if length == 0
        || bytes
            .get(end)
            .is_some_and(|&byte| word(byte) || byte == b'/')
    {
        return None;
    }
    let significant = text.get(digits..end)?.trim_start_matches('0');
    let number = significant
        .parse::<u64>()
        .ok()
        .filter(|&number| number <= 9_007_199_254_740_991);
    Some(Target {
        path: text.get(start..hash)?,
        number,
        end,
    })
}

fn next_gitlab_target(text: &str, end: usize) -> Option<Target<'_>> {
    let next = skip_whitespace(text, end);
    if text.as_bytes().get(next) == Some(&b',') {
        let start = skip_whitespace(text, next + 1);
        // `and` after a comma is optional; it can also start a repository path.
        if start > next + 1
            && let Some(after_and) = and_end(text, start)
        {
            let target_start = skip_whitespace(text, after_and);
            if let Some(mut target) = parse_target(text, target_start) {
                // The inner reference scan includes a joined `and` in the path.
                if target_start == after_and {
                    target.path = text.get(start..target_start + target.path.len())?;
                }
                return Some(target);
            }
        }
        return parse_target(text, start);
    }
    if next == end {
        return None;
    }
    let after_and = and_end(text, next)?;
    let start = skip_whitespace(text, after_and);
    if start == after_and {
        return None;
    }
    parse_target(text, start)
}

fn and_end(text: &str, start: usize) -> Option<usize> {
    let end = start.checked_add(3)?;
    text.get(start..end)?
        .eq_ignore_ascii_case("and")
        .then_some(end)
}

fn skip_whitespace(text: &str, start: usize) -> usize {
    text.get(start..).map_or(start, |tail| {
        start + tail.len() - tail.trim_start_matches(crate::js_whitespace).len()
    })
}

fn word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn path_character(byte: u8) -> bool {
    word(byte) || matches!(byte, b'.' | b'-')
}

fn find_from(text: &str, needle: &str, from: usize) -> Option<usize> {
    text.get(from..)?.find(needle).map(|offset| from + offset)
}

fn remove_spans(
    text: &str,
    mut next: impl FnMut(&str, usize) -> Option<(usize, usize)>,
) -> Cow<'_, str> {
    let Some((mut start, mut end)) = next(text, 0) else {
        return Cow::Borrowed(text);
    };
    let mut output = String::with_capacity(text.len());
    let mut from = 0;
    loop {
        if let Some(visible) = text.get(from..start) {
            output.push_str(visible);
        }
        output.push(' ');
        from = end;
        let Some(span) = next(text, from) else {
            break;
        };
        (start, end) = span;
    }
    if let Some(visible) = text.get(from..) {
        output.push_str(visible);
    }
    Cow::Owned(output)
}

fn remove_fences(text: &str) -> Cow<'_, str> {
    let mut backtick = text.find("```");
    let mut tilde = text.find("~~~");
    remove_spans(text, |text, from| {
        if backtick.is_some_and(|start| start < from) {
            backtick = find_from(text, "```", from);
        }
        if tilde.is_some_and(|start| start < from) {
            tilde = find_from(text, "~~~", from);
        }
        let (start, marker) = match (backtick, tilde) {
            (Some(left), Some(right)) if left < right => (left, b'`'),
            (_, Some(right)) => (right, b'~'),
            (Some(left), None) => (left, b'`'),
            (None, None) => return None,
        };
        let opening = marker_run(text, start, marker);
        let mut cursor = start + opening;
        while let Some(offset) = text.get(cursor..)?.find(char::from(marker)) {
            let close = cursor + offset;
            let length = marker_run(text, close, marker);
            if length >= opening {
                return Some((start, close + opening));
            }
            cursor = close + length;
        }
        Some((start, text.len()))
    })
}

fn marker_run(text: &str, start: usize, marker: u8) -> usize {
    text.as_bytes().get(start..).map_or(0, |tail| {
        tail.iter().take_while(|&&byte| byte == marker).count()
    })
}

fn inline_span(text: &str, mut cursor: usize) -> Option<(usize, usize)> {
    while let Some(start) = find_from(text, "`", cursor) {
        let content = start + 1;
        let end = content + text.get(content..)?.find(['`', '\n'])?;
        if text.as_bytes().get(end) == Some(&b'`') {
            return Some((start, end + 1));
        }
        cursor = end + 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Provider, closing_issue_numbers};

    #[test]
    fn matches_pinned_factory_closing_references() -> Result<(), Box<dyn std::error::Error>> {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../parity/closing_references.json"))?;
        assert_eq!(cases.len(), 30);
        for case in cases {
            let provider = match case["provider"].as_str() {
                Some("github") => Provider::GitHub,
                Some("gitlab") => Provider::GitLab,
                _ => return Err("unknown provider in capture".into()),
            };
            let repository = case["repository"]
                .as_str()
                .ok_or("missing captured repository")?;
            assert_eq!(
                json!(closing_issue_numbers(
                    case["text"].as_str(),
                    provider,
                    repository
                )),
                case["expected"],
                "{}",
                case["name"]
            );
        }
        Ok(())
    }

    #[test]
    fn matches_factory_closing_reference_separators() -> Result<(), Box<dyn std::error::Error>> {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../parity/closing_references_separators.json"))?;
        assert_eq!(cases.len(), 26);
        for case in cases {
            let provider = match case["provider"].as_str() {
                Some("github") => Provider::GitHub,
                Some("gitlab") => Provider::GitLab,
                _ => return Err("unknown provider in capture".into()),
            };
            let repository = case["repository"]
                .as_str()
                .ok_or("missing captured repository")?;
            assert_eq!(
                json!(closing_issue_numbers(
                    case["text"].as_str(),
                    provider,
                    repository
                )),
                case["expected"],
                "{}",
                case["name"]
            );
        }
        Ok(())
    }
}
