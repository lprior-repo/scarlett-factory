//! Read workflow step results from one caller-supplied, coherent run snapshot.

use std::collections::HashSet;

use crate::workflow_journal::WorkflowRunEntry;
use crate::workflow_projection::js_property_order;
use crate::workflow_steps::{WorkflowStepsError, latest_step_results_from};
use serde::Deserialize;
use serde_json::{Map, Number, Value};

/// The stored header fields that accompany a workflow run's journal snapshot.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredWorkflowRunHeader {
    pub header: Map<String, Value>,
    pub last_seq: u64,
    #[serde(default)]
    pub run_token: Option<String>,
    #[serde(default)]
    pub start_state_seq: Option<u64>,
    pub state_seq: u64,
    pub state_patch_count: u64,
    pub state_patch_bytes: u64,
    pub state_bytes: Option<u64>,
    #[serde(default)]
    pub resource_id: Option<String>,
}

/// A header and its entries as observed together by the caller.
///
/// This value models a coherent snapshot only. It does not perform storage reads, make them
/// atomic, or retry if the underlying store changes.
#[derive(Clone, Copy, Debug)]
pub struct WorkflowRunSnapshot<'a> {
    pub header: Option<&'a StoredWorkflowRunHeader>,
    pub entries: &'a [WorkflowRunEntry],
}

/// Read selected latest step results, returning `None` for a missing or mismatched header.
///
/// `up_to_seq` is inclusive. The caller supplies the header and entries as one coherent
/// snapshot; this function performs no storage operation. Duplicate and unknown IDs have no
/// effect, and an empty ID list returns `Some({})` when the header matches.
///
/// # Errors
/// Returns an error when a selected step patch cannot be represented as portable JSON.
pub fn load_workflow_run_steps(
    snapshot: WorkflowRunSnapshot<'_>,
    step_ids: &[String],
    up_to_seq: Option<u64>,
    expected_last_seq: Option<u64>,
    expected_run_token: Option<&str>,
) -> Result<Option<Value>, WorkflowStepsError> {
    let Some(header) = snapshot.header else {
        return Ok(None);
    };
    if expected_last_seq.is_some_and(|expected| expected != header.last_seq)
        || expected_run_token.is_some_and(|expected| header.run_token.as_deref() != Some(expected))
    {
        return Ok(None);
    }
    let requested: HashSet<&str> = step_ids.iter().map(String::as_str).collect();
    let entries = snapshot
        .entries
        .iter()
        .filter(|entry| up_to_seq.is_none_or(|cutoff| entry.seq() <= cutoff));
    let results = latest_step_results_from(entries, |step_id| requested.contains(step_id))?;
    Ok(Some(steps_object(results)))
}

/// Read one step together with the current stored header from the same supplied snapshot.
///
/// Unlike `load_workflow_run_steps`, this method has no expected-sequence/token guards and no
/// historical cutoff.
///
/// # Errors
/// Returns an error when a selected step patch cannot be represented as portable JSON.
pub fn load_workflow_run_step(
    snapshot: WorkflowRunSnapshot<'_>,
    step_id: &str,
) -> Result<Option<Value>, WorkflowStepsError> {
    let Some(header) = snapshot.header else {
        return Ok(None);
    };
    let results =
        latest_step_results_from(snapshot.entries.iter(), |candidate| candidate == step_id)?;
    let mut stored_header = Map::new();
    stored_header.insert("header".to_owned(), Value::Object(header.header.clone()));
    stored_header.insert(
        "lastSeq".to_owned(),
        Value::Number(Number::from(header.last_seq)),
    );
    if let Some(token) = &header.run_token {
        stored_header.insert("runToken".to_owned(), Value::String(token.clone()));
    }
    if let Some(seq) = header.start_state_seq {
        stored_header.insert("startStateSeq".to_owned(), Value::Number(Number::from(seq)));
    }
    stored_header.insert(
        "stateSeq".to_owned(),
        Value::Number(Number::from(header.state_seq)),
    );
    stored_header.insert(
        "statePatchCount".to_owned(),
        Value::Number(Number::from(header.state_patch_count)),
    );
    stored_header.insert(
        "statePatchBytes".to_owned(),
        Value::Number(Number::from(header.state_patch_bytes)),
    );
    stored_header.insert(
        "stateBytes".to_owned(),
        header
            .state_bytes
            .map_or(Value::Null, |bytes| Value::Number(Number::from(bytes))),
    );
    if let Some(resource_id) = &header.resource_id {
        stored_header.insert("resourceId".to_owned(), Value::String(resource_id.clone()));
    }
    stored_header.insert("steps".to_owned(), steps_object(results));
    Ok(Some(Value::Object(stored_header)))
}

fn steps_object(results: Vec<(&str, std::borrow::Cow<'_, Value>)>) -> Value {
    let steps = results
        .into_iter()
        .map(|(step_id, result)| (step_id.to_owned(), result.into_owned()))
        .collect();
    Value::Object(js_property_order(steps))
}
