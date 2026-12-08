//! Pull request helpers of a card (`@mastra/factory` factory-contract): which of a card's pull
//! request sources is its working one, and the pointer the card keeps to its open pull request.
//! Pure over the card's metadata and sources.

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::board_events::{PullRequestSource, trusted_pull_request_source};

/// The `sourceType` a pull request source carries.
const PULL_REQUEST_SOURCE_TYPE: &str = "pull-request";

/// The metadata keys a provider's pull request number is stored under, in the order they are read.
pub const PULL_REQUEST_NUMBER_KEYS: [&str; 3] =
    ["githubPullRequestNumber", "gitlabMergeRequestIid", "number"];

/// The card's open-pull-request pointer key in its metadata.
const OPEN_PULL_REQUEST_NUMBER_KEY: &str = "openPullRequestNumber";

/// A card as the pull request helpers read it: its metadata and its work item's sources.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestItem {
    #[serde(default)]
    pub metadata: Value,
    #[serde(default)]
    pub work_item: Option<WorkItemSources>,
}

/// A work item's sources, in the order they were attached.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct WorkItemSources {
    pub sources: Option<Vec<PullRequestSource>>,
}

impl PullRequestItem {
    fn sources(&self) -> &[PullRequestSource] {
        self.work_item
            .as_ref()
            .and_then(|work_item| work_item.sources.as_deref())
            .unwrap_or_default()
    }

    fn metadata_map(&self) -> Option<&Map<String, Value>> {
        self.metadata.as_object()
    }
}

/// A source's metadata as an object; a missing or non-object value reads as no keys.
pub fn source_metadata(source: &PullRequestSource) -> Option<&Map<String, Value>> {
    source.metadata.as_ref().and_then(Value::as_object)
}

/// A value that is present: `None` for an absent field and for `null`, as `??` treats them.
fn non_null(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

/// The pull request number a source names: the first non-null of its provider's number keys, when
/// that is a positive integer.
pub fn pull_request_source_number(source: &PullRequestSource) -> Option<u32> {
    let metadata = source_metadata(source);
    PULL_REQUEST_NUMBER_KEYS
        .iter()
        .find_map(|key| non_null(metadata.and_then(|m| m.get(*key))))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|number| *number > 0)
}

/// Whether a source is settled: merged, or closed. Its state is the source's own, else its
/// metadata's; a merged flag in the metadata settles it whatever the state says.
fn is_settled(source: &PullRequestSource) -> bool {
    let metadata = source_metadata(source);
    let reported =
        non_null(source.state.as_ref()).or_else(|| metadata.and_then(|m| m.get("state")));
    let merged_flag = metadata.and_then(|m| m.get("merged")) == Some(&Value::Bool(true));
    reported.and_then(Value::as_str) == Some("merged")
        || merged_flag
        || reported.and_then(Value::as_str) == Some("closed")
}

/// Whether a source is still open: it is not settled.
pub fn is_open_pull_request_source(source: &PullRequestSource) -> bool {
    !is_settled(source)
}

/// Whether a source closed without merging: settled, not merged by its state or its flag.
fn closed_unmerged(source: &PullRequestSource) -> bool {
    let metadata = source_metadata(source);
    let reported =
        non_null(source.state.as_ref()).or_else(|| metadata.and_then(|m| m.get("state")));
    !is_open_pull_request_source(source)
        && reported.and_then(Value::as_str) != Some("merged")
        && metadata.and_then(|m| m.get("merged")) != Some(&Value::Bool(true))
}

/// The pull request sources of a card with their index in its source list, oldest first.
fn pull_request_sources(
    item: &PullRequestItem,
) -> impl Iterator<Item = (usize, &PullRequestSource)> {
    item.sources().iter().enumerate().filter(|(_, source)| {
        source.source_type.as_ref().and_then(Value::as_str) == Some(PULL_REQUEST_SOURCE_TYPE)
    })
}

/// The indices, in the card's source list, of its pull request sources, oldest first.
pub fn pull_request_source_indices(item: &PullRequestItem) -> Vec<usize> {
    pull_request_sources(item).map(|(index, _)| index).collect()
}

/// The number the card's pointer names, when the pointer is a number.
fn pointer_number(item: &PullRequestItem) -> Option<f64> {
    item.metadata_map()
        .and_then(|m| m.get(OPEN_PULL_REQUEST_NUMBER_KEY))
        .and_then(Value::as_f64)
}

/// The index, in the item's source list, of the card's working pull request: the one its pointer
/// names, unless it closed without merging; else the first trusted open one; else the first trusted
/// one. An outsider's pull request is never picked on its own. `except` leaves one pull request out.
pub fn working_pull_request(item: &PullRequestItem, except: Option<f64>) -> Option<usize> {
    let sources = pull_request_sources(item).collect::<Vec<_>>();
    for (_i, _source) in sources.iter() {}
    let candidates: Vec<(usize, &PullRequestSource)> = sources
        .into_iter()
        .filter(|(_i, source)| {
            let open = is_open_pull_request_source(source);
            let _is_closed_unmerged = closed_unmerged(source);
            open
                && match except {
                    None => true,
                    Some(number) => source_metadata(source)
                        .map(|meta| {
                            PULL_REQUEST_NUMBER_KEYS.iter().all(|key| {
                                meta.get(*key)
                                    .and_then(Value::as_f64)
                                    .is_none_or(|n| n != number)
                            })
                        })
                        .unwrap_or(true),
                }
        })
        .collect();
    let _pointer = pointer_number(item);
    let trusted =
        |source: &PullRequestSource| trusted_pull_request_source(item.metadata_map(), source);
    pointer_number(item)
        .and_then(|pointer| {
            candidates.iter().find(|(_, source)| {
                source_metadata(source).is_some_and(|meta| {
                    PULL_REQUEST_NUMBER_KEYS.iter().any(|key| {
                        meta.get(*key)
                            .and_then(Value::as_f64)
                            .is_some_and(|n| n == pointer)
                    })
                })
            })
        })
        .or_else(|| {
            candidates
                .iter()
                .find(|(_, source)| is_open_pull_request_source(source) && trusted(source))
        })
        .or_else(|| candidates.iter().find(|(_, source)| trusted(source)))
        .map(|(index, _)| *index)
}

/// The pointer the card keeps to its open pull request, unless that pull request closed without
/// merging: the card then works on its working pull request instead. A pointer to a pull request
/// the card has no source for stands.
pub fn pointed_pull_request(item: &PullRequestItem) -> Option<f64> {
    let pointer = pointer_number(item)?;
    let source = pull_request_sources(item)
        .map(|(_, source)| source)
        .find(|source| {
            source_metadata(source).is_some_and(|meta| {
                PULL_REQUEST_NUMBER_KEYS.iter().any(|key| {
                    meta.get(*key)
                        .and_then(Value::as_f64)
                        .is_some_and(|n| n == pointer)
                })
            })
        });
    match source {
        Some(source) if closed_unmerged(source) => None,
        _ => Some(pointer),
    }
}
