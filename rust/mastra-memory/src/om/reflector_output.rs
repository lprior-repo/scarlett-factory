//! `parseReflectorOutput` and the observation-group reconciliation it runs, from `@mastra/memory`'s
//! observational memory (`src-CHDmfrJu.js`: `parseReflectorOutput` 36519, `parseExtractedValues` 24541,
//! `stripExtractorSections` 24599, `reconcileObservationGroupsFromReflection` 31129,
//! `deriveObservationGroupProvenance` 31110, `combineObservationGroupRanges` 31066,
//! `parseReflectionObservationGroupSections` 30975).
//!
//! Only the no-extractor shape is ported: the Factory never sets `reflectionConfig.extractors`.
//! `<extracted-values>` blocks are still stripped and their JSON is still checked, so malformed blocks
//! are reported as extraction failures.
//!
//! The original mints the fallback anchor id with `generateAnchorId()`, which is random. The caller
//! supplies that id through `new_anchor_id`, so the output is deterministic for a given source.
use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use super::degenerate::{
    detect_degenerate_repetition, sanitize_observation_lines, strip_ephemeral_anchor_ids,
};
use super::observation_groups::{
    ObservationGroup, parse_observation_groups, wrap_observation_group,
};
use super::reflector::parse_reflector_section_xml;
use crate::js;

const EXTRACTED_VALUES_SLUG: &str = "extracted-values";
const EXTRACTED_VALUES_PLACEHOLDER: &str = "Write only the extracted values JSON object here.";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// `/^##\s+Group\s+/m`
static REFLECTION_GROUP_SPLIT: LazyLock<Regex> = LazyLock::new(|| compile(r"(?m)^##\s+Group\s+"));
/// `/^_range:\s*`[^`]*`_\s*\n?/m`
static RANGE_METADATA: LazyLock<Regex> =
    LazyLock::new(|| compile(r"(?m)^_range:\s*`[^`]*`_\s*\n?"));
/// `` /`([^`]+)`/ ``
static HEADING_ID: LazyLock<Regex> = LazyLock::new(|| compile(r"`([^`]+)`"));
/// `` /<extracted-values>([\s\S]*?)<\/extracted-values>/gi ``
static EXTRACTED_VALUES_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| compile(r"(?is)<extracted-values>(.*?)</extracted-values>"));
/// `` /[ \t]*<extracted-values>[\s\S]*?<\/extracted-values>\s*/gi ``
static EXTRACTED_VALUES_STRIP: LazyLock<Regex> =
    LazyLock::new(|| compile(r"(?is)[ \t]*<extracted-values>.*?</extracted-values>\s*"));

fn compile(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(regex) => regex,
        Err(err) => unreachable!("invalid constant pattern {pattern:?}: {err}"),
    }
}

/// An extraction failure. `error` is the JSON-parse message for malformed blocks, which is the
/// `serde_json` text rather than V8's wording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractionFailure {
    pub slug: String,
    pub error: String,
}

/// The result of `parseReflectorOutput`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReflectorOutput {
    pub observations: String,
    pub degenerate: bool,
    pub suggested_continuation: Option<String>,
    pub extraction_failures: Vec<ExtractionFailure>,
}

/// `parseReflectorOutput(output, sourceObservations, [])`.
///
/// `source_observations` is the observation text the reflector compressed. An empty string is falsy
/// in the original and takes the no-reconcile path. `new_anchor_id` is called at most once.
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
    let stripped = EXTRACTED_VALUES_STRIP.replace_all(output, "");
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

/// `parseExtractedValues` with no inline extractors: only the JSON of each block is checked.
fn extracted_values_failures(output: &str) -> Vec<ExtractionFailure> {
    let mut failures = Vec::new();
    for captures in EXTRACTED_VALUES_BLOCK.captures_iter(output) {
        let raw = js::trim(captures.get(1).map_or("", |m| m.as_str()));
        if raw.is_empty() || raw.starts_with(EXTRACTED_VALUES_PLACEHOLDER) {
            continue;
        }
        match serde_json::from_str::<serde_json::Value>(raw) {
            Ok(serde_json::Value::Object(_)) => {}
            Ok(_) => failures.push(ExtractionFailure {
                slug: EXTRACTED_VALUES_SLUG.to_owned(),
                error: format!("{EXTRACTED_VALUES_SLUG} must contain a JSON object."),
            }),
            Err(err) => failures.push(ExtractionFailure {
                slug: EXTRACTED_VALUES_SLUG.to_owned(),
                error: err.to_string(),
            }),
        }
    }
    failures
}

/// `reconcileObservationGroupsFromReflection`. `None` when the source has no observation groups.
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

/// `deriveObservationGroupProvenance`.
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

/// `parseReflectionObservationGroupSections`.
fn parse_reflection_sections(content: &str) -> Vec<ReflectionSection> {
    let normalized = js::trim(content);
    if normalized.is_empty() || !REFLECTION_GROUP_SPLIT.is_match(normalized) {
        return Vec::new();
    }
    REFLECTION_GROUP_SPLIT
        .split(normalized)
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

/// `stripReflectionGroupMetadata`: removes the first `_range: …_` line, then trims.
fn strip_range_metadata(body: &str) -> String {
    js::trim(&RANGE_METADATA.replacen(body, 1, "")).to_owned()
}

/// `getCanonicalGroupId`: the first backticked token in the heading, or `derived-group-N`.
fn canonical_group_id(heading: &str, index: usize) -> String {
    HEADING_ID
        .captures(heading)
        .and_then(|captures| captures.get(1))
        .map(|m| js::trim(m.as_str()))
        .filter(|id| !id.is_empty())
        .map_or_else(|| format!("derived-group-{}", index + 1), str::to_owned)
}

/// `getContentLines`: trimmed, non-empty lines.
fn content_lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n')
        .map(js::trim)
        .filter(|line| !line.is_empty())
}

/// A `(text, numeric value)` endpoint and the `(low, high)` pair of one segment.
type Endpoint<'a> = (&'a str, u64);
type Span<'a> = (Endpoint<'a>, Endpoint<'a>);

/// `combineObservationGroupRanges`: the unique comma-separated segments, collapsed to the lowest
/// numeric start and highest numeric end when every segment is a safe-integer `start:end`.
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

/// `spanRangeSegments`.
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
/// `getRangeEndpoints`: `start:end` with both sides non-empty.
fn range_endpoints(segment: &str) -> Option<(&str, &str)> {
    let mut parts = segment.split(':').map(js::trim);
    let start = parts.next()?;
    let end = parts.next()?;
    if parts.next().is_some() || start.is_empty() || end.is_empty() {
        return None;
    }
    Some((start, end))
}

/// `/^\d+$/` with `Number.isSafeInteger`.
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
}
