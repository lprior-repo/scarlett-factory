use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::memory::{js, om::degenerate::strip_ephemeral_anchor_ids};

const OPEN: &str = "<observation-group";
const CLOSE: &str = "</observation-group>";
const NESTED_OPEN_LINE: &str = "\n<observation-group";

fn optional_regex(pattern: &str) -> Option<Regex> {
    match Regex::new(pattern) {
        Ok(regex) => Some(regex),
        Err(_) => None,
    }
}

static ATTRIBUTE: LazyLock<Option<Regex>> =
    LazyLock::new(|| optional_regex(r#"([A-Za-z0-9_][A-Za-z0-9_-]*)="([^"]*)""#));
static NONCRITICAL_EMOJI: LazyLock<Option<Regex>> = LazyLock::new(|| optional_regex(r"[🟡🟢]\s*"));
static ARROW_INDICATOR: LazyLock<Option<Regex>> = LazyLock::new(|| optional_regex(r"\s*->\s*"));
static DOUBLE_SPACE: LazyLock<Option<Regex>> = LazyLock::new(|| optional_regex(r" {2,}"));
static MESSAGE_BOUNDARY: LazyLock<Option<Regex>> = LazyLock::new(|| {
    optional_regex(
        r"(?-u)\n{2,}--- message boundary \(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z\) ---\n{2,}",
    )
});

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

fn slice(text: &str, from: usize, to: usize) -> &str {
    match text.get(from..to) {
        Some(value) => value,
        None => "",
    }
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
    let mut nested_floor = 0;

    for _ in 0..len {
        if cursor >= len {
            break;
        }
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

fn replace_tags(observations: &str, mut replace: impl FnMut(&Tag<'_>) -> String) -> String {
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

fn parse_attributes(text: &str) -> HashMap<&str, &str> {
    let Some(attribute) = ATTRIBUTE.as_ref() else {
        return HashMap::new();
    };
    attribute
        .captures_iter(text)
        .filter_map(|captures| Some((captures.get(1)?.as_str(), captures.get(2)?.as_str())))
        .collect()
}

pub fn strip_observation_groups(observations: &str) -> String {
    if observations.is_empty() {
        return String::new();
    }
    let replaced = replace_tags(observations, |tag| js::trim(tag.content).to_owned());
    js::trim(&collapse_blank_lines(&replaced)).to_owned()
}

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

fn render_observation_groups(observations: &str) -> Option<String> {
    if !observations.contains(OPEN) {
        return None;
    }
    let mut valid = false;
    let rendered = replace_tags(observations, |tag| {
        let attributes = parse_attributes(tag.attributes);
        let id = match attributes.get("id").copied() {
            Some(id) => id,
            None => "",
        };
        let range = match attributes.get("range").copied() {
            Some(range) => range,
            None => "",
        };
        if id.is_empty() || range.is_empty() {
            return js::trim(tag.content).to_owned();
        }
        valid = true;
        let kind = if attributes.get("kind") == Some(&"reflection") {
            "\n_kind: reflection_"
        } else {
            ""
        };
        format!(
            "## Group `{id}`{kind}\n_range: `{range}`_\n\n{}",
            js::trim(tag.content)
        )
    });
    valid.then(|| collapse_blank_lines(&rendered))
}

pub fn observation_context_chunks(observations: &str) -> Vec<String> {
    let optimized = match render_observation_groups(observations) {
        Some(rendered) => rendered,
        None => optimize_observations_for_context(observations),
    };
    let trimmed = js::trim(&optimized);
    if trimmed.is_empty() {
        return Vec::new();
    }
    match MESSAGE_BOUNDARY.as_ref() {
        Some(boundary) => owned_chunks(
            boundary
                .split(trimmed)
                .map(js::trim)
                .filter(|chunk| !chunk.is_empty()),
        ),
        None => owned_chunks(std::iter::once(trimmed)),
    }
}

fn owned_chunks<'a>(chunks: impl Iterator<Item = &'a str>) -> Vec<String> {
    chunks.map(str::to_owned).collect()
}

fn replace_all<'a>(regex: &'a Option<Regex>, text: &'a str, replacement: &str) -> Cow<'a, str> {
    match regex {
        Some(regex) => regex.replace_all(text, replacement),
        None => Cow::Borrowed(text),
    }
}

fn optimize_observations_for_context(observations: &str) -> String {
    let text = strip_ephemeral_anchor_ids(observations);
    let text = replace_all(&NONCRITICAL_EMOJI, &text, "");
    let text = replace_all(&ARROW_INDICATOR, &text, " ");
    collapse_blank_lines(&replace_all(&DOUBLE_SPACE, &text, " "))
}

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

#[cfg(test)]
mod tests {
    use super::{observation_context_chunks, render_observation_groups};

    #[test]
    fn captured_provider_prompt_observation_group_renders_as_recorded() {
        let observations = "<observations>\n<observation-group id=\"30b38c5a1c7a1080\" range=\"93dffbc2-f561-4f86-b8d2-c93de259d77b:93dffbc2-f561-4f86-b8d2-c93de259d77b\">\n- The project tracks a single test card.\n</observation-group>\n</observations>";
        let expected = "<observations>\n## Group `30b38c5a1c7a1080`\n_range: `93dffbc2-f561-4f86-b8d2-c93de259d77b:93dffbc2-f561-4f86-b8d2-c93de259d77b`_\n\n- The project tracks a single test card.\n</observations>";
        assert_eq!(
            render_observation_groups(observations).as_deref(),
            Some(expected)
        );
    }

    #[test]
    fn mixed_group_kinds_render_reflection_kind_only_when_present() {
        let observations = "<observation-group id=\"g1\" range=\"m1:m2\" kind=\"observation\">\n- First.\n</observation-group>\n\n<observation-group id=\"g2\" range=\"m3:m4\" kind=\"reflection\">\n- Second.\n</observation-group>";
        let expected = "## Group `g1`\n_range: `m1:m2`_\n\n- First.\n\n## Group `g2`\n_kind: reflection_\n_range: `m3:m4`_\n\n- Second.";
        assert_eq!(
            render_observation_groups(observations).as_deref(),
            Some(expected)
        );
    }

    #[test]
    fn missing_attributes_drop_tag_and_keep_content_when_a_valid_group_exists() {
        let observations = "<observation-group id=\"valid\" range=\"m1:m1\">\n- Keep.\n</observation-group>\n\n<observation-group kind=\"reflection\">\n- Untagged.\n</observation-group>";
        let expected = "## Group `valid`\n_range: `m1:m1`_\n\n- Keep.\n\n- Untagged.";
        assert_eq!(
            render_observation_groups(observations).as_deref(),
            Some(expected)
        );
        assert_eq!(
            render_observation_groups("<observation-group>\n- Missing.\n</observation-group>"),
            None
        );
    }

    #[test]
    fn context_chunks_optimize_plain_observations() {
        assert_eq!(
            observation_context_chunks("🟡 [O1] Old -> current\n\n\n[O2] New"),
            ["[O1] Old current\n\nNew"]
        );
    }

    #[test]
    fn context_chunks_render_group_observations() {
        assert_eq!(
            observation_context_chunks(
                "<observation-group id=\"g1\" range=\"m1:m1\" kind=\"reflection\">\n- 🟡 [O1] Remember -> this.\n</observation-group>"
            ),
            vec!["## Group `g1`\n_kind: reflection_\n_range: `m1:m1`_\n\n- 🟡 [O1] Remember -> this.".to_owned()]
        );
    }

    #[test]
    fn context_chunks_split_only_the_pinned_message_boundary() {
        assert_eq!(
            observation_context_chunks(
                "First\n\n--- message boundary (2026-01-02T03:04:05.678Z) ---\n\nSecond"
            ),
            vec!["First".to_owned(), "Second".to_owned()]
        );
    }
}
