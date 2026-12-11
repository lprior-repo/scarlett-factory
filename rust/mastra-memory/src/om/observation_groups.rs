//! `<observation-group>` tags ported from `@mastra/memory`'s observational memory
//! (`src-CHDmfrJu.js` 30882-31041): tag scanning, stripping, and attribute parsing.
use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::js;

const OPEN: &str = "<observation-group";
const CLOSE: &str = "</observation-group>";
const NESTED_OPEN_LINE: &str = "\n<observation-group";

/// `([\w][\w-]*)="([^"]*)"`. JavaScript's `\w` is ASCII-only, so the classes are spelled out.
static ATTRIBUTE: LazyLock<Regex> =
    LazyLock::new(
        || match Regex::new(r#"([A-Za-z0-9_][A-Za-z0-9_-]*)="([^"]*)""#) {
            Ok(regex) => regex,
            Err(err) => unreachable!("invalid constant attribute pattern: {err}"),
        },
    );

/// A complete `<observation-group>` as the original parses it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationGroup {
    pub id: String,
    pub range: String,
    pub kind: Option<String>,
    pub content: String,
}

struct Tag<'a> {
    start: usize,
    end: usize,
    attributes: &'a str,
    content: &'a str,
}

struct Span {
    start: usize,
    end: usize,
}

struct Scan<'a> {
    tags: Vec<Tag<'a>>,
    incomplete_openings: Vec<Span>,
}

/// `text[from..to]`, or `""` if the bounds are not char boundaries. Every bound this module
/// computes is next to an ASCII delimiter, so the fallback is never taken.
fn slice(text: &str, from: usize, to: usize) -> &str {
    text.get(from..to).unwrap_or("")
}

fn find_from(text: &str, pattern: &str, from: usize) -> Option<usize> {
    text.get(from..)?.find(pattern).map(|index| index + from)
}

fn is_line_start(text: &str, index: usize) -> bool {
    index == 0 || text.as_bytes().get(index - 1) == Some(&b'\n')
}

fn scan(observations: &str) -> Scan<'_> {
    let len = observations.len();
    let mut tags = Vec::new();
    let mut incomplete_openings = Vec::new();
    let mut cursor = 0;
    let mut close_floor = 0;
    // The original starts at -1; 0 behaves the same because the first check is `nested_floor <= open_end`.
    let mut nested_floor = 0;

    while cursor < len {
        let Some(start) = find_from(observations, OPEN, cursor) else {
            break;
        };
        let attributes_start = start + OPEN.len();
        let next_is_space = observations
            .get(attributes_start..)
            .and_then(|rest| rest.chars().next())
            .is_some_and(js::is_js_space);
        if !next_is_space {
            cursor = attributes_start;
            continue;
        }
        let Some(open_end) = find_from(observations, ">", attributes_start) else {
            break;
        };
        let Some(close_start) = find_from(observations, CLOSE, (open_end + 1).max(close_floor))
        else {
            if is_line_start(observations, start) {
                incomplete_openings.push(Span {
                    start,
                    end: open_end + 1,
                });
            }
            close_floor = len;
            cursor = open_end + 1;
            continue;
        };
        if nested_floor <= open_end {
            nested_floor = find_from(observations, NESTED_OPEN_LINE, open_end)
                .map_or(len, |line_open| line_open + 1);
        }
        if nested_floor < close_start {
            incomplete_openings.push(Span {
                start,
                end: open_end + 1,
            });
            close_floor = close_start;
            cursor = nested_floor;
            continue;
        }
        tags.push(Tag {
            start,
            end: close_start + CLOSE.len(),
            attributes: slice(observations, attributes_start, open_end),
            content: slice(observations, open_end + 1, close_start),
        });
        close_floor = close_start;
        cursor = close_start + CLOSE.len();
    }
    Scan {
        tags,
        incomplete_openings,
    }
}

/// Copies text up to each unclosed opening tag before `limit`, dropping the tag itself.
fn drop_incomplete_before(
    observations: &str,
    incomplete: &[Span],
    next: &mut usize,
    limit: usize,
    cursor: &mut usize,
    out: &mut String,
) {
    while let Some(opening) = incomplete
        .get(*next)
        .filter(|opening| opening.start < limit)
    {
        *next += 1;
        if opening.start < *cursor {
            continue;
        }
        out.push_str(slice(observations, *cursor, opening.start));
        *cursor = opening.end;
    }
}

/// `replaceObservationGroupTags`: rewrites each complete tag with `replace`, keeping everything else.
fn replace_tags(observations: &str, replace: impl Fn(&Tag<'_>) -> String) -> String {
    let Scan {
        tags,
        incomplete_openings,
    } = scan(observations);
    let mut out = String::with_capacity(observations.len());
    let mut cursor = 0;
    let mut next_opening = 0;
    for tag in &tags {
        drop_incomplete_before(
            observations,
            &incomplete_openings,
            &mut next_opening,
            tag.start,
            &mut cursor,
            &mut out,
        );
        out.push_str(slice(observations, cursor, tag.start));
        out.push_str(&replace(tag));
        cursor = tag.end;
    }
    drop_incomplete_before(
        observations,
        &incomplete_openings,
        &mut next_opening,
        usize::MAX,
        &mut cursor,
        &mut out,
    );
    out.push_str(slice(observations, cursor, observations.len()));
    out
}

/// `replace(/\n{3,}/g, "\n\n")`.
fn collapse_blank_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut newlines = 0usize;
    for ch in text.chars() {
        if ch == '\n' {
            newlines += 1;
            if newlines <= 2 {
                out.push(ch);
            }
        } else {
            newlines = 0;
            out.push(ch);
        }
    }
    out
}

/// Attributes in document order; a repeated key keeps its last value, as a JS object assignment does.
fn parse_attributes(text: &str) -> HashMap<&str, &str> {
    ATTRIBUTE
        .captures_iter(text)
        .filter_map(|captures| Some((captures.get(1)?.as_str(), captures.get(2)?.as_str())))
        .collect()
}

/// `stripObservationGroups`: unwraps every complete group to its trimmed content.
pub fn strip_observation_groups(observations: &str) -> String {
    if observations.is_empty() {
        return String::new();
    }
    let replaced = replace_tags(observations, |tag| js::trim(tag.content).to_owned());
    js::trim(&collapse_blank_lines(&replaced)).to_owned()
}

/// `parseObservationGroups`: complete groups that carry both `id` and `range`.
pub fn parse_observation_groups(observations: &str) -> Vec<ObservationGroup> {
    scan(observations)
        .tags
        .iter()
        .filter_map(|tag| {
            let attributes = parse_attributes(tag.attributes);
            let id = attributes.get("id").copied().filter(|id| !id.is_empty())?;
            let range = attributes
                .get("range")
                .copied()
                .filter(|range| !range.is_empty())?;
            Some(ObservationGroup {
                id: id.to_owned(),
                range: range.to_owned(),
                kind: attributes.get("kind").map(|kind| (*kind).to_owned()),
                content: js::trim(tag.content).to_owned(),
            })
        })
        .collect()
}

/// `wrapInObservationGroup`. The anchor id is supplied by the caller.
pub fn wrap_observation_group(
    observations: &str,
    range: &str,
    id: &str,
    kind: Option<&str>,
) -> String {
    let content = js::trim(observations);
    let kind_attribute = kind
        .filter(|kind| !kind.is_empty())
        .map_or_else(String::new, |kind| format!(" kind=\"{kind}\""));
    format!(
        "<observation-group id=\"{id}\" range=\"{range}\"{kind_attribute}>\n{content}\n</observation-group>"
    )
}
