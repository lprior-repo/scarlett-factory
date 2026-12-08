//! The pull-request helpers of `packages/_internals/factory-contract` that the
//! head-recording path reads: source enumeration, the provider number, the
//! reported status, and the card's working pull request.
//!
//! Sources and card metadata stay JSON (`serde_json::Value`) because the
//! JavaScript reads them with `??` and `typeof` checks on untyped records; the
//! accessors here reproduce those checks exactly.

use serde_json::Value;

/// The card fields the pull-request helpers read: its metadata and its
/// `workItem` record (whose `sources` list holds the attached sources).
#[derive(Debug, Clone, Copy)]
pub struct CardView<'a> {
    pub metadata: &'a Value,
    pub work_item: &'a Value,
}

/// A JSON value with `null` treated as absent, matching JavaScript `??`.
pub fn nullish(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

fn field<'a>(object: &'a Value, key: &str) -> Option<&'a Value> {
    nullish(object.get(key))
}

fn text(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str)
}

/// `source.metadata ?? {}`.
fn source_metadata(source: &Value) -> &Value {
    static EMPTY: Value = Value::Null;
    field(source, "metadata").unwrap_or(&EMPTY)
}

/// Every pull-request source on a card, in list order.
pub fn pull_request_sources<'a>(card: &CardView<'a>) -> Vec<&'a Value> {
    card.work_item
        .get("sources")
        .and_then(Value::as_array)
        .map(|sources| {
            sources
                .iter()
                .filter(|source| text(source.get("sourceType")) == Some("pull-request"))
                .collect()
        })
        .unwrap_or_default()
}

/// `pullRequestSourceNumber`: the first non-null of the GitHub number, the
/// GitLab IID and `number`. That value alone is validated, so a present but
/// invalid value does not fall through to the next key.
pub fn pull_request_source_number(source: &Value) -> Option<i64> {
    let metadata = source_metadata(source);
    let value = field(metadata, "githubPullRequestNumber")
        .or_else(|| field(metadata, "gitlabMergeRequestIid"))
        .or_else(|| field(metadata, "number"))?;
    let number = value.as_f64()?;
    (number.fract() == 0.0 && number >= 1.0 && number <= i64::MAX as f64).then_some(number as i64)
}

/// `reportedStatus`: `None` (JavaScript `undefined`) when the state is not a
/// recognised provider state.
pub fn reported_status(state: Option<&Value>, metadata: &Value) -> Option<&'static str> {
    let reported = text(nullish(state).or_else(|| field(metadata, "state")));
    if reported == Some("merged") || field(metadata, "merged") == Some(&Value::Bool(true)) {
        return Some("merged");
    }
    match reported {
        Some("closed") => Some("closed"),
        Some("open" | "opened" | "locked") => {
            Some(if field(metadata, "draft") == Some(&Value::Bool(true)) {
                "draft"
            } else {
                "open"
            })
        }
        _ => None,
    }
}

/// `isSettledChangeRequest`: a merged or closed status.
pub fn is_settled(status: Option<&str>) -> bool {
    matches!(status, Some("merged" | "closed"))
}

/// `isOpenPullRequestSource`: anything that is not merged or closed, including
/// an unrecognised state.
pub fn is_open_pull_request_source(source: &Value) -> bool {
    let status = reported_status(field(source, "state"), source_metadata(source));
    !is_settled(status)
}

/// `closedUnmerged`: the source is settled, not reported as merged in either
/// its state or its metadata, and not flagged `merged: true`.
pub fn closed_unmerged(source: &Value) -> bool {
    let metadata = source_metadata(source);
    !is_open_pull_request_source(source)
        && text(nullish(field(source, "state")).or_else(|| field(metadata, "state")))
            != Some("merged")
        && field(metadata, "merged") != Some(&Value::Bool(true))
}

/// `pullRequestTrustKey`: `<provider>:<externalId>`, with JavaScript's
/// `undefined` rendering for an absent part.
fn trust_key(source: &Value) -> String {
    let part = |key: &str| text(field(source, key)).unwrap_or("undefined").to_owned();
    format!("{}:{}", part("provider"), part("externalId"))
}

/// `trustedPullRequestSource`: not listed under `untrustedPullRequests`.
pub fn trusted_pull_request_source(card: &CardView<'_>, source: &Value) -> bool {
    let listed = field(card.metadata, "untrustedPullRequests").and_then(Value::as_array);
    let key = trust_key(source);
    !listed.is_some_and(|keys| {
        keys.iter()
            .any(|entry| entry.as_str() == Some(key.as_str()))
    })
}

/// `workingPullRequest`: the card's working pull request. The pointer
/// `openPullRequestNumber` wins unless that source closed unmerged; otherwise
/// the first trusted open source, then the first trusted source. `except`
/// leaves one provider number out.
pub fn working_pull_request<'a>(card: &CardView<'a>, except: Option<i64>) -> Option<&'a Value> {
    let sources: Vec<&'a Value> = pull_request_sources(card)
        .into_iter()
        .filter(|source| !closed_unmerged(source))
        .filter(|source| {
            except.is_none_or(|excluded| pull_request_source_number(source) != Some(excluded))
        })
        .collect();
    let pointer = card
        .metadata
        .get("openPullRequestNumber")
        .and_then(Value::as_f64);
    pointer
        .and_then(|pointer| {
            sources.iter().copied().find(|source| {
                pull_request_source_number(source).map(|n| n as f64) == Some(pointer)
            })
        })
        .or_else(|| {
            sources.iter().copied().find(|source| {
                is_open_pull_request_source(source) && trusted_pull_request_source(card, source)
            })
        })
        .or_else(|| {
            sources
                .iter()
                .copied()
                .find(|source| trusted_pull_request_source(card, source))
        })
}
