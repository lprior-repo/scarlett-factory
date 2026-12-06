//! JSON-only workflow-run projections from caller-supplied, coherent snapshots.

use std::borrow::Cow;
use std::collections::HashSet;

use crate::workflow_journal::{
    StateRef, StateVersion, WorkflowJournalError, WorkflowRunEntry, materialize_state,
    materialize_state_resolving,
};
use crate::workflow_projection::{
    WorkflowProjectionError, js_property_order, summarize_step_result, take_state_keys,
};
use crate::workflow_steps::{WorkflowStepsError, latest_step_results, latest_step_results_from};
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
/// `state_base` is the already-materialized referenced state, when the run journal starts from
/// another run. The caller supplies all members as one coherent snapshot; this type does not read,
/// resolve, or retry storage.
#[derive(Clone, Copy, Debug)]
pub struct WorkflowRunSnapshot<'a> {
    pub header: Option<&'a StoredWorkflowRunHeader>,
    pub entries: &'a [WorkflowRunEntry],
    pub state_base: Option<&'a Value>,
}

/// Controls whether successful step results are reduced to their summary fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuccessfulSteps {
    Full,
    Summary,
}

/// Return the stored header projection, or `None` when the snapshot has no run.
pub fn load_workflow_run_header(snapshot: WorkflowRunSnapshot<'_>) -> Option<Value> {
    snapshot
        .header
        .map(|header| Value::Object(stored_header_fields(header, true)))
}

/// Load a run's state at the latest sequence or an inclusive historical sequence.
///
/// When that version's journal chain refers to another run, `resolve_state_base` is
/// called with that exact historical reference. Its caller must resolve within the
/// same coherent storage snapshot; a missing referenced run is represented by `None`
/// and materializes as an empty base. This portable projection does not recurse into
/// storage itself. Omitted `keys` returns the whole state; an empty list returns `{}`.
///
/// # Errors
/// Returns an error when the historical chain or a state patch cannot be materialized.
pub fn load_workflow_run_state<'a>(
    snapshot: WorkflowRunSnapshot<'_>,
    seq: Option<u64>,
    keys: Option<&[String]>,
    resolve_state_base: impl FnOnce(&StateRef) -> Option<Cow<'a, Value>>,
) -> Result<Option<Value>, WorkflowJournalError> {
    if snapshot.header.is_none() {
        return Ok(None);
    }
    let version = seq.map(|seq| StateVersion { seq, draft: false });
    let state =
        materialize_state_resolving(snapshot.entries, version.as_ref(), resolve_state_base)?;
    Ok(Some(take_state_keys(state, keys)))
}

/// Return a complete JSON-only stored run projection, or `None` when the snapshot has no run.
///
/// The run projection deliberately omits `resourceId`, unlike the header and step projections.
/// State is rebuilt from this run's state journal and an optional caller-supplied base.
///
/// # Errors
/// Returns an error when a state chain or step patch cannot be materialized as portable JSON.
pub fn load_workflow_run(
    snapshot: WorkflowRunSnapshot<'_>,
    successful_steps: SuccessfulSteps,
) -> Result<Option<Value>, WorkflowProjectionError> {
    let Some(header) = snapshot.header else {
        return Ok(None);
    };
    let latest = latest_step_results(snapshot.entries, None)?;
    let state = materialize_state(snapshot.entries, None, snapshot.state_base)?;
    let mut steps = Map::new();
    let mut summarized_step_ids = Vec::new();
    for (step_id, result) in latest {
        let summarize = successful_steps == SuccessfulSteps::Summary
            && step_id != "input"
            && result.get("status").and_then(Value::as_str) == Some("success");
        if summarize {
            summarized_step_ids.push(Value::String(step_id.to_owned()));
        }
        // Mastra assigns into `{}`; the inherited __proto__ setter does not make an own property.
        if step_id != "__proto__" {
            let result = if summarize {
                summarize_step_result(&result)
            } else {
                result.into_owned()
            };
            steps.insert(step_id.to_owned(), result);
        }
    }
    let mut run = stored_header_fields(header, false);
    run.insert("state".to_owned(), state);
    run.insert("steps".to_owned(), Value::Object(js_property_order(steps)));
    run.insert(
        "summarizedStepIds".to_owned(),
        Value::Array(summarized_step_ids),
    );
    Ok(Some(Value::Object(run)))
}

/// Rebuild the legacy-compatible snapshot returned by a v2 storage adapter.
///
/// # Errors
/// Returns a projection error if the stored state or step patches cannot be materialized.
pub fn materialize_workflow_snapshot(
    mut header: Map<String, Value>,
    entries: &[WorkflowRunEntry],
    state_base: Option<&Value>,
) -> Result<Value, WorkflowProjectionError> {
    let steps = latest_step_results(entries, None)?;
    let context = steps
        .into_iter()
        .map(|(id, result)| (id.to_owned(), result.into_owned()))
        .collect();
    header.insert("context".into(), Value::Object(js_property_order(context)));
    header.insert(
        "value".into(),
        materialize_state(entries, None, state_base)?,
    );
    Ok(Value::Object(header))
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
    let mut stored_header = stored_header_fields(header, true);
    stored_header.insert("steps".to_owned(), steps_object(results));
    Ok(Some(Value::Object(stored_header)))
}

fn stored_header_fields(
    header: &StoredWorkflowRunHeader,
    include_resource: bool,
) -> Map<String, Value> {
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
    if include_resource && let Some(resource_id) = &header.resource_id {
        stored_header.insert("resourceId".to_owned(), Value::String(resource_id.clone()));
    }
    stored_header
}

fn steps_object(results: Vec<(&str, Cow<'_, Value>)>) -> Value {
    let steps = results
        .into_iter()
        .map(|(step_id, result)| (step_id.to_owned(), result.into_owned()))
        .collect();
    Value::Object(js_property_order(steps))
}
