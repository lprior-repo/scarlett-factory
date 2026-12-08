//! Pull request sources on a card (`factory-contract`'s pull request helpers): which source is the
//! card's working pull request, which one `openPullRequestNumber` points at, and whether a source
//! is trusted. Works on the raw JSON values, reading numbers and strings as JavaScript does.

use serde_json::Value;

use super::{field, present};
use crate::board_events::js_string;

const PULL_REQUEST: &str = "pull-request";

/// Whether `value` is the string `expected`; a non-string is never equal, as `===` reads it.
fn is_str(value: Option<&Value>, expected: &str) -> bool {
    value.and_then(Value::as_str) == Some(expected)
}

/// `source.metadata ?? {}`, read field by field: a missing or non-object metadata has no fields.
fn meta_value<'a>(source: &'a Value, key: &str) -> Option<&'a Value> {
    present(field(source, "metadata").and_then(|metadata| field(metadata, key)))
}

/// `source.state ?? source.metadata?.state`: the status a source reports.
fn reported_state(source: &Value) -> Option<&Value> {
    present(field(source, "state")).or_else(|| meta_value(source, "state"))
}

/// Whether `value` is a pull request source (`sourceType === "pull-request"`).
pub(super) fn is_pull_request_source(source: &Value) -> bool {
    is_str(field(source, "sourceType"), PULL_REQUEST)
}

/// `pullRequestSources`: the sources of a work item that are pull requests, in order.
pub(super) fn pull_request_sources<'a>(sources: &[&'a Value]) -> Vec<&'a Value> {
    sources
        .iter()
        .copied()
        .filter(|source| is_pull_request_source(source))
        .collect()
}

/// `pullRequestSourceNumber`: the first of a source's provider numbers that is set, when it is a
/// positive integer, with its JSON value.
pub(super) fn source_number(source: &Value) -> Option<(&Value, f64)> {
    let number = present(meta_value(source, "githubPullRequestNumber"))
        .or_else(|| present(meta_value(source, "gitlabMergeRequestIid")))
        .or_else(|| meta_value(source, "number"))?;
    let value = number.as_f64()?;
    (value.fract() == 0.0 && value > 0.0).then_some((number, value))
}

/// `isOpenPullRequestSource`: a source that is neither merged nor closed. One reporting no status
/// at all counts as open.
pub(super) fn is_open(source: &Value) -> bool {
    !(is_str(reported_state(source), "merged")
        || meta_value(source, "merged") == Some(&Value::Bool(true))
        || is_str(reported_state(source), "closed"))
}

/// `closedUnmerged`: closed, and neither merged nor marked merged.
fn closed_unmerged(source: &Value) -> bool {
    !is_open(source)
        && !is_str(reported_state(source), "merged")
        && meta_value(source, "merged") != Some(&Value::Bool(true))
}

/// `trustedPullRequestSource`: a source is trusted unless the card's `untrustedPullRequests` lists
/// it as `<provider>:<externalId>`. A missing field reads as `undefined` in that key, a `null` as
/// `null`.
pub(super) fn trusted(metadata: &Value, source: &Value) -> bool {
    let key = format!(
        "{}:{}",
        field(source, "provider").map_or_else(|| "undefined".to_owned(), js_string),
        field(source, "externalId").map_or_else(|| "undefined".to_owned(), js_string),
    );
    let listed = field(metadata, "untrustedPullRequests").and_then(Value::as_array);
    !listed.is_some_and(|list| {
        list.iter()
            .any(|entry| entry.as_str() == Some(key.as_str()))
    })
}

/// The number `openPullRequestNumber` names, when it is a JSON number.
fn pointer_number(metadata: &Value) -> Option<f64> {
    field(metadata, "openPullRequestNumber").and_then(Value::as_f64)
}

/// `workingPullRequest`: the source the pointer names, unless it closed without merging; else the
/// first trusted open source; else the first trusted source.
pub(super) fn working_pull_request<'a>(
    metadata: &Value,
    sources: &[&'a Value],
) -> Option<&'a Value> {
    let candidates: Vec<&'a Value> = sources
        .iter()
        .copied()
        .filter(|source| !closed_unmerged(source))
        .collect();
    let pointed = pointer_number(metadata).and_then(|pointer| {
        candidates
            .iter()
            .copied()
            .find(|source| source_number(source).is_some_and(|(_, number)| number == pointer))
    });
    pointed
        .or_else(|| {
            candidates
                .iter()
                .copied()
                .find(|source| is_open(source) && trusted(metadata, source))
        })
        .or_else(|| {
            candidates
                .iter()
                .copied()
                .find(|source| trusted(metadata, source))
        })
}

/// `pointedPullRequest`: the number `openPullRequestNumber` names, unless a source with that number
/// closed without merging. A pointer naming no source of the card stands.
pub(super) fn pointed_pull_request<'a>(
    metadata: &'a Value,
    sources: &[&Value],
) -> Option<&'a Value> {
    let pointer_value = field(metadata, "openPullRequestNumber")?;
    let pointer = pointer_value.as_f64()?;
    let source = sources
        .iter()
        .find(|source| source_number(source).is_some_and(|(_, number)| number == pointer));
    match source {
        Some(source) if closed_unmerged(source) => None,
        _ => Some(pointer_value),
    }
}
