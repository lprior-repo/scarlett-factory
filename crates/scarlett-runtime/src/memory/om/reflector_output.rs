use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;

use super::degenerate::{
    detect_degenerate_repetition, sanitize_observation_lines, strip_ephemeral_anchor_ids,
};
use super::observation_groups::{
    ObservationGroup, parse_observation_groups, wrap_observation_group,
};
use super::reflector::{find_ascii_ci, line_starts, parse_reflector_section_xml};
use crate::memory::js;

const EXTRACTED_VALUES_SLUG: &str = "extracted-values";
const EXTRACTED_VALUES_OPEN: &str = "<extracted-values>";
const EXTRACTED_VALUES_CLOSE: &str = "</extracted-values>";
const EXTRACTED_VALUES_PLACEHOLDER: &str = "Write only the extracted values JSON object here.";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

static HEADING_ID: LazyLock<Regex> = LazyLock::new(|| compile(r"`([^`]+)`"));

fn compile(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(regex) => regex,
        Err(err) => unreachable!("invalid constant pattern {pattern:?}: {err}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionFailure {
    pub slug: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReflectorOutput {
    pub observations: String,
    pub degenerate: bool,
    pub suggested_continuation: Option<String>,
    pub extraction_failures: Vec<ExtractionFailure>,
}

pub fn parse_reflector_output(
    output: &str,
    source_observations: Option<&str>,
    new_anchor_id: impl FnOnce() -> String,
) -> ReflectorOutput {
    if detect_degenerate_repetition(&sanitize_observation_lines(output)) {
        return ReflectorOutput {
            observations: String::new(),
            degenerate: true,
            suggested_continuation: None,
            extraction_failures: Vec::new(),
        };
    }
    let extraction_failures = extracted_values_failures(output);
    let stripped = strip_extracted_values(output);
    let sections = parse_reflector_section_xml(&stripped);
    let sanitized = sanitize_observation_lines(&strip_ephemeral_anchor_ids(&sections.observations))
        .into_owned();
    let observations = source_observations
        .filter(|source| !source.is_empty())
        .and_then(|source| {
            reconcile_observation_groups_from_reflection(&sanitized, source, new_anchor_id)
        })
        .unwrap_or(sanitized);
    ReflectorOutput {
        observations,
        degenerate: false,
        suggested_continuation: Some(sections.suggested_response).filter(|text| !text.is_empty()),
        extraction_failures,
    }
}

fn extracted_values_failures(output: &str) -> Vec<ExtractionFailure> {
    extracted_values_blocks(output)
        .filter_map(|block| {
            let raw = js::trim(block);
            if raw.is_empty() || raw.starts_with(EXTRACTED_VALUES_PLACEHOLDER) {
                return None;
            }
            let error = match json_parse_error(raw) {
                Some(message) => message,
                None if raw.starts_with('{') => return None,
                None => format!("{EXTRACTED_VALUES_SLUG} must contain a JSON object."),
            };
            Some(ExtractionFailure {
                slug: EXTRACTED_VALUES_SLUG.to_owned(),
                error,
            })
        })
        .collect()
}

fn extracted_values_blocks(output: &str) -> impl Iterator<Item = &str> {
    let mut resume_at = 0;
    std::iter::from_fn(move || {
        let body =
            find_ascii_ci(output, EXTRACTED_VALUES_OPEN, resume_at)? + EXTRACTED_VALUES_OPEN.len();
        let close = find_ascii_ci(output, EXTRACTED_VALUES_CLOSE, body)?;
        resume_at = close + EXTRACTED_VALUES_CLOSE.len();
        output.get(body..close)
    })
}

fn strip_extracted_values(output: &str) -> String {
    let bytes = output.as_bytes();
    let mut stripped = String::with_capacity(output.len());
    let mut resume_at = 0;
    while let Some(open) = find_ascii_ci(output, EXTRACTED_VALUES_OPEN, resume_at) {
        let Some(close) = find_ascii_ci(
            output,
            EXTRACTED_VALUES_CLOSE,
            open + EXTRACTED_VALUES_OPEN.len(),
        ) else {
            break;
        };
        let mut start = open;
        while start > resume_at && matches!(bytes[start - 1], b' ' | b'\t') {
            start -= 1;
        }
        let after = &output[close + EXTRACTED_VALUES_CLOSE.len()..];
        let end = output.len() - after.trim_start_matches(js::is_js_space).len();
        stripped.push_str(&output[resume_at..start]);
        resume_at = end;
    }
    stripped.push_str(&output[resume_at..]);
    stripped
}

pub fn reconcile_observation_groups_from_reflection(
    content: &str,
    source_observations: &str,
    new_anchor_id: impl FnOnce() -> String,
) -> Option<String> {
    let source_groups = parse_observation_groups(source_observations);
    if source_groups.is_empty() {
        return None;
    }
    let normalized = js::trim(content);
    if normalized.is_empty() {
        return Some(String::new());
    }
    let derived = derive_observation_group_provenance(normalized, &source_groups);
    if !derived.is_empty() {
        let wrapped: Vec<String> = derived
            .iter()
            .map(|group| {
                wrap_observation_group(&group.content, &group.range, &group.id, Some("reflection"))
            })
            .collect();
        return Some(wrapped.join("\n\n"));
    }
    let range = combine_observation_group_ranges(source_groups.iter().map(|g| g.range.as_str()));
    Some(wrap_observation_group(
        normalized,
        &range,
        &new_anchor_id(),
        Some("reflection"),
    ))
}

struct DerivedGroup {
    id: String,
    range: String,
    content: String,
}

struct ReflectionSection {
    heading: String,
    body: String,
}

fn derive_observation_group_provenance(
    content: &str,
    groups: &[ObservationGroup],
) -> Vec<DerivedGroup> {
    let sections = parse_reflection_sections(content);
    if sections.is_empty() || groups.is_empty() {
        return Vec::new();
    }
    let last = groups.len() - 1;
    sections
        .into_iter()
        .enumerate()
        .map(|(index, section)| {
            let id = canonical_group_id(&section.heading, index);
            let identified = groups.iter().position(|group| group.id == id);
            let body_lines: HashSet<&str> = content_lines(&section.body).collect();
            let matching: Vec<usize> = (0..groups.len())
                .filter(|&i| content_lines(&groups[i].content).any(|l| body_lines.contains(l)))
                .collect();
            let selected: Vec<usize> = match identified {
                Some(identified_index) => {
                    let identified_lines: HashSet<&str> =
                        content_lines(&groups[identified_index].content).collect();
                    let contributing: Vec<usize> = matching
                        .iter()
                        .copied()
                        .filter(|&i| {
                            groups[i].id != groups[identified_index].id
                                && content_lines(&groups[i].content).any(|l| {
                                    body_lines.contains(l) && !identified_lines.contains(l)
                                })
                        })
                        .collect();
                    (0..groups.len())
                        .filter(|&i| i == identified_index || contributing.contains(&i))
                        .collect()
                }
                None if !matching.is_empty() => matching,
                None => vec![index.min(last)],
            };
            let range = combine_observation_group_ranges(
                selected.iter().map(|&i| groups[i].range.as_str()),
            );
            DerivedGroup {
                id,
                range,
                content: section.body,
            }
        })
        .collect()
}

fn parse_reflection_sections(content: &str) -> Vec<ReflectionSection> {
    split_at_group_headings(js::trim(content))
        .unwrap_or_default()
        .into_iter()
        .map(js::trim)
        .filter(|section| !section.is_empty())
        .map(|section| {
            let (heading, rest) = match section.find('\n') {
                Some(newline) => (&section[..newline], &section[newline + 1..]),
                None => (section, ""),
            };
            ReflectionSection {
                heading: js::trim(heading).to_owned(),
                body: strip_range_metadata(js::trim(rest)),
            }
        })
        .collect()
}

fn split_at_group_headings(text: &str) -> Option<Vec<&str>> {
    let mut pieces = Vec::new();
    let mut piece_start = 0;
    for line_start in line_starts(text) {
        if line_start < piece_start {
            continue;
        }
        if let Some(match_end) = group_heading_end(text, line_start) {
            pieces.push(&text[piece_start..line_start]);
            piece_start = match_end;
        }
    }
    if pieces.is_empty() {
        return None;
    }
    pieces.push(&text[piece_start..]);
    Some(pieces)
}

fn group_heading_end(text: &str, at: usize) -> Option<usize> {
    let rest = text.get(at..)?.strip_prefix("##")?;
    let after_hashes = rest.trim_start_matches(js::is_js_space);
    if after_hashes.len() == rest.len() {
        return None;
    }
    let rest = after_hashes.strip_prefix("Group")?;
    let after_group = rest.trim_start_matches(js::is_js_space);
    if after_group.len() == rest.len() {
        return None;
    }
    Some(text.len() - after_group.len())
}

fn strip_range_metadata(body: &str) -> String {
    let stripped =
        match line_starts(body).find_map(|at| range_metadata_end(body, at).map(|end| (at, end))) {
            Some((at, end)) => format!("{}{}", &body[..at], &body[end..]),
            None => body.to_owned(),
        };
    js::trim(&stripped).to_owned()
}

fn range_metadata_end(body: &str, at: usize) -> Option<usize> {
    let rest = body.get(at..)?.strip_prefix("_range:")?;
    let rest = rest.trim_start_matches(js::is_js_space).strip_prefix('`')?;
    let rest = rest[rest.find('`')?..]
        .strip_prefix('`')?
        .strip_prefix('_')?;
    let after = rest.trim_start_matches(js::is_js_space);
    Some(body.len() - after.len())
}

fn canonical_group_id(heading: &str, index: usize) -> String {
    HEADING_ID
        .captures(heading)
        .and_then(|captures| captures.get(1))
        .map(|m| js::trim(m.as_str()))
        .filter(|id| !id.is_empty())
        .map_or_else(|| format!("derived-group-{}", index + 1), str::to_owned)
}

fn content_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n')
        .map(js::trim)
        .filter(|line| !line.is_empty())
}

type Endpoint<'a> = (&'a str, u64);
type Span<'a> = (Endpoint<'a>, Endpoint<'a>);

pub fn combine_observation_group_ranges<'a>(ranges: impl Iterator<Item = &'a str>) -> String {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut segments: Vec<&str> = Vec::new();
    for range in ranges {
        for segment in range.split(',').map(js::trim).filter(|s| !s.is_empty()) {
            if seen.insert(segment) {
                segments.push(segment);
            }
        }
    }
    if segments.is_empty() {
        return String::new();
    }
    let mut pairs: Vec<Span> = Vec::with_capacity(segments.len());
    for segment in &segments {
        let Some((start, end)) = range_endpoints(segment) else {
            return span_range_segments(&segments);
        };
        let (Some(start_value), Some(end_value)) = (safe_index(start), safe_index(end)) else {
            return span_range_segments(&segments);
        };
        let (s, e) = ((start, start_value), (end, end_value));
        pairs.push(if start_value <= end_value {
            (s, e)
        } else {
            (e, s)
        });
    }
    let mut iter = pairs.into_iter();
    let Some(init) = iter.next() else {
        return String::new();
    };
    let (first, last) = iter.fold((init, init), |(first, last), pair| {
        (
            if pair.0.1 < first.0.1 { pair } else { first },
            if pair.1.1 > last.1.1 { pair } else { last },
        )
    });
    format!("{}:{}", first.0.0, last.1.0)
}

fn span_range_segments(segments: &[&str]) -> String {
    let endpoints = segments
        .iter()
        .map(|segment| range_endpoints(segment))
        .collect::<Option<Vec<_>>>();
    match endpoints.as_deref().map(|e| (e.first(), e.last())) {
        Some((Some(first), Some(last))) => format!("{}:{}", first.0, last.1),
        _ => segments.join(","),
    }
}
fn range_endpoints(segment: &str) -> Option<(&str, &str)> {
    let mut parts = segment.split(':').map(js::trim);
    let start = parts.next()?;
    let end = parts.next()?;
    if parts.next().is_some() || start.is_empty() || end.is_empty() {
        return None;
    }
    Some((start, end))
}

fn safe_index(label: &str) -> Option<u64> {
    if label.is_empty() || !label.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    label
        .parse::<u64>()
        .ok()
        .filter(|value| *value <= MAX_SAFE_INTEGER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_endpoints_require_exactly_two_nonempty_sides() {
        assert_eq!(range_endpoints("1 : 4"), Some(("1", "4")));
        assert_eq!(range_endpoints("1:2:3"), None);
        assert_eq!(range_endpoints(":4"), None);
    }

    #[test]
    fn group_headings_split_on_js_line_terminators() {
        assert_eq!(
            split_at_group_headings("a\r## Group\u{a0}`O1`\u{2028}## Group\t`O2`"),
            Some(vec!["a\r", "`O1`\u{2028}", "`O2`"])
        );
        assert_eq!(split_at_group_headings("\u{feff}## Group `O1`"), None);
    }

    #[test]
    fn range_metadata_is_removed_once_with_trailing_js_space() {
        assert_eq!(
            strip_range_metadata("_range: `1:4`_\u{2028}\n* a\n_range: `9:9`_"),
            "* a\n_range: `9:9`_"
        );
    }

    #[test]
    fn extracted_values_tags_are_ascii_case_insensitive() {
        assert_eq!(
            extracted_values_failures(
                "<EXTRACTED-values>[1]</extracted-values><extracted-values>{}</extracted-values>"
            ),
            vec![ExtractionFailure {
                slug: EXTRACTED_VALUES_SLUG.to_owned(),
                error: "extracted-values must contain a JSON object.".to_owned(),
            }]
        );
    }

    #[test]
    fn strip_takes_leading_blanks_and_trailing_js_space_only() {
        assert_eq!(
            strip_extracted_values("a \t<Extracted-Values>x</extracted-values>\u{feff}\n\u{a0}b"),
            "ab"
        );
    }
}
