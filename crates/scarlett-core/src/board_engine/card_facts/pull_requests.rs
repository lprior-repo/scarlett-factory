use std::borrow::Cow;

use serde_json::Value;

use super::{field, present};
use crate::board_engine::board_events::js_string;

const PULL_REQUEST: &str = "pull-request";

fn is_str(value: Option<&Value>, expected: &str) -> bool {
    value.and_then(Value::as_str) == Some(expected)
}

fn meta_value<'a>(source: &'a Value, key: &str) -> Option<&'a Value> {
    present(field(source, "metadata").and_then(|metadata| field(metadata, key)))
}

fn reported_state(source: &Value) -> Option<&Value> {
    present(field(source, "state")).or_else(|| meta_value(source, "state"))
}

pub(super) fn is_pull_request_source(source: &Value) -> bool {
    is_str(field(source, "sourceType"), PULL_REQUEST)
}

pub(super) fn pull_request_sources<'a>(sources: &[&'a Value]) -> Vec<&'a Value> {
    sources
        .iter()
        .copied()
        .filter(|source| is_pull_request_source(source))
        .collect()
}

pub(super) fn source_number(source: &Value) -> Option<(&Value, f64)> {
    let number = present(meta_value(source, "githubPullRequestNumber"))
        .or_else(|| present(meta_value(source, "gitlabMergeRequestIid")))
        .or_else(|| meta_value(source, "number"))?;
    let value = number.as_f64()?;
    (value.fract() == 0.0 && value > 0.0).then_some((number, value))
}

pub(super) fn is_open(source: &Value) -> bool {
    !(is_str(reported_state(source), "merged")
        || meta_value(source, "merged") == Some(&Value::Bool(true))
        || is_str(reported_state(source), "closed"))
}

fn closed_unmerged(source: &Value) -> bool {
    !is_open(source)
        && !is_str(reported_state(source), "merged")
        && meta_value(source, "merged") != Some(&Value::Bool(true))
}

pub(super) fn trusted(metadata: &Value, source: &Value) -> bool {
    let key = format!(
        "{}:{}",
        field(source, "provider").map_or_else(|| Cow::Borrowed("undefined"), js_string),
        field(source, "externalId").map_or_else(|| Cow::Borrowed("undefined"), js_string),
    );
    let listed = field(metadata, "untrustedPullRequests").and_then(Value::as_array);
    !listed.is_some_and(|list| {
        list.iter()
            .any(|entry| entry.as_str() == Some(key.as_str()))
    })
}

fn pointer_number(metadata: &Value) -> Option<f64> {
    field(metadata, "openPullRequestNumber").and_then(Value::as_f64)
}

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
