use serde::Deserialize;
use serde_json::{Map, Value};

use crate::board_engine::board_events::{PullRequestSource, trusted_pull_request_source};

const PULL_REQUEST_SOURCE_TYPE: &str = "pull-request";

pub const PULL_REQUEST_NUMBER_KEYS: [&str; 3] =
    ["githubPullRequestNumber", "gitlabMergeRequestIid", "number"];

const OPEN_PULL_REQUEST_NUMBER_KEY: &str = "openPullRequestNumber";

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestItem {
    #[serde(default)]
    pub metadata: Value,
    #[serde(default)]
    pub work_item: Option<WorkItemSources>,
}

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

pub fn source_metadata(source: &PullRequestSource) -> Option<&Map<String, Value>> {
    source.metadata.as_ref().and_then(Value::as_object)
}

fn non_null(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

pub fn pull_request_source_number(source: &PullRequestSource) -> Option<u32> {
    let metadata = source_metadata(source);
    PULL_REQUEST_NUMBER_KEYS
        .iter()
        .find_map(|key| non_null(metadata.and_then(|m| m.get(*key))))
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|number| *number > 0)
}

fn is_settled(source: &PullRequestSource) -> bool {
    let metadata = source_metadata(source);
    let reported =
        non_null(source.state.as_ref()).or_else(|| metadata.and_then(|m| m.get("state")));
    let merged_flag = metadata.and_then(|m| m.get("merged")) == Some(&Value::Bool(true));
    reported.and_then(Value::as_str) == Some("merged")
        || merged_flag
        || reported.and_then(Value::as_str) == Some("closed")
}

pub fn is_open_pull_request_source(source: &PullRequestSource) -> bool {
    !is_settled(source)
}

fn closed_unmerged(source: &PullRequestSource) -> bool {
    let metadata = source_metadata(source);
    let reported =
        non_null(source.state.as_ref()).or_else(|| metadata.and_then(|m| m.get("state")));
    !is_open_pull_request_source(source)
        && reported.and_then(Value::as_str) != Some("merged")
        && metadata.and_then(|m| m.get("merged")) != Some(&Value::Bool(true))
}

fn pull_request_sources(
    item: &PullRequestItem,
) -> impl Iterator<Item = (usize, &PullRequestSource)> {
    item.sources().iter().enumerate().filter(|(_, source)| {
        source.source_type.as_ref().and_then(Value::as_str) == Some(PULL_REQUEST_SOURCE_TYPE)
    })
}

pub fn pull_request_source_indices(item: &PullRequestItem) -> Vec<usize> {
    pull_request_sources(item).map(|(index, _)| index).collect()
}

fn pointer_number(item: &PullRequestItem) -> Option<f64> {
    item.metadata_map()
        .and_then(|m| m.get(OPEN_PULL_REQUEST_NUMBER_KEY))
        .and_then(Value::as_f64)
}

pub fn working_pull_request(item: &PullRequestItem, except: Option<f64>) -> Option<usize> {
    let sources = pull_request_sources(item).collect::<Vec<_>>();
    for (_i, _source) in sources.iter() {}
    let candidates: Vec<(usize, &PullRequestSource)> = sources
        .into_iter()
        .filter(|(_i, source)| {
            !closed_unmerged(source)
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
