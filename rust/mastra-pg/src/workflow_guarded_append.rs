//! Occurrence-guarded, headerless workflow step appends.

use mastra_contracts::{
    workflow_checkpoint::state_columns_write_json,
    workflow_write_inputs::{WorkflowWriteState, journal_entries},
};
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction, types::Json};
use thiserror::Error;

use crate::{
    workflow_append::{
        AppendWrite, HeaderlessAppend, WorkflowAppendError, WorkflowAppendResult,
        append_without_header_in_transaction, checkpoint_after_append,
    },
    workflow_snapshot_compat::{WorkflowSnapshotCompatError, load_v2_snapshot_in_transaction},
    workflow_state_reads::js_truthy,
    workflow_step_reads::{WorkflowStepReadError, load_steps_in_transaction},
    workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_write_fence},
};

const RUNS_TABLE: &str = "\"public\".\"mastra_workflow_runs\"";

/// A predecessor that may be pruned only after this event has claimed its input.
#[derive(Clone, Copy, Debug)]
pub struct WorkflowStepPreviousGuard<'a> {
    pub step_id: &'a str,
    pub event_id: &'a str,
    pub result: &'a Value,
}

/// Guard for a delivery beginning or replaying a step occurrence.
#[derive(Clone, Copy, Debug)]
pub struct WorkflowStepStartGuard<'a> {
    pub event_id: &'a str,
    pub expected_started_by: Option<&'a str>,
    pub previous_step: Option<WorkflowStepPreviousGuard<'a>>,
}

/// Guard for completion of a step occurrence.
#[derive(Clone, Copy, Debug)]
pub struct WorkflowStepCompletionGuard<'a> {
    pub event_id: &'a str,
    pub prune_only: bool,
}

/// The reason a guarded delivery was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowStepConflictReason {
    Stale,
    Completed,
    Missing,
}

/// A typed occurrence conflict, optionally carrying the stored completion context.
#[derive(Clone, Debug, Error)]
#[error("workflow step delivery rejected ({reason:?})")]
pub struct WorkflowStepConflictError {
    pub code: &'static str,
    pub reason: WorkflowStepConflictReason,
    pub stored_result: Option<Value>,
    pub stored_request_context: Option<Map<String, Value>>,
    pub stored_snapshot: Option<Value>,
}

/// Parameters for appending exactly one guarded step result.
#[derive(Clone, Copy, Debug)]
pub struct WorkflowGuardedAppendRequest<'a> {
    pub workflow_name: &'a str,
    pub run_id: &'a str,
    pub steps: &'a Map<String, Value>,
    pub step_patches: &'a Map<String, Value>,
    pub state: Option<&'a Value>,
    pub state_patch: Option<&'a Value>,
    pub request_context: Option<&'a Map<String, Value>>,
    pub start_state_seq: Option<i32>,
    pub expected_status: Option<&'a [String]>,
    pub start_guard: Option<WorkflowStepStartGuard<'a>>,
    pub completion_guard: Option<WorkflowStepCompletionGuard<'a>>,
    pub fence: Option<RunWriteFence<'a>>,
}

/// Failures appending a guarded workflow step.
#[derive(Debug, Error)]
pub enum WorkflowGuardedAppendError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    #[error(transparent)]
    Append(#[from] WorkflowAppendError),
    #[error(transparent)]
    StepRead(#[from] WorkflowStepReadError),
    #[error(transparent)]
    Snapshot(#[from] WorkflowSnapshotCompatError),
    #[error("a guarded append writes exactly one step")]
    StepCount,
    #[error(transparent)]
    Conflict(#[from] Box<WorkflowStepConflictError>),
}

/// Atomically checks occurrence guards and appends one step without rewriting the run header.
///
/// The ownership fence is locked before the run row. A status mismatch returns `None`; a missing
/// run with a guard is a typed `Missing` conflict. All checks and writes share one transaction.
pub async fn append_guarded_workflow_step(
    pool: &PgPool,
    request: WorkflowGuardedAppendRequest<'_>,
) -> Result<Option<WorkflowAppendResult>, WorkflowGuardedAppendError> {
    let step_id = sole_step_id(request.steps)?;
    let mut tx = pool.begin().await?;
    let result = append_guarded_in_transaction(&mut tx, request, step_id).await?;
    tx.commit().await?;
    let Some(write) = result else { return Ok(None) };
    checkpoint_after_append(
        pool,
        request.workflow_name,
        request.run_id,
        write.state_columns,
    )
    .await;
    Ok(Some(WorkflowAppendResult {
        last_seq: write.last_seq,
        run_token: write.run_token,
    }))
}

fn sole_step_id(steps: &Map<String, Value>) -> Result<&str, WorkflowGuardedAppendError> {
    let mut ids = steps.keys();
    let Some(step_id) = ids.next().filter(|step_id| !step_id.is_empty()) else {
        return Err(WorkflowGuardedAppendError::StepCount);
    };
    if ids.next().is_some() {
        return Err(WorkflowGuardedAppendError::StepCount);
    }
    Ok(step_id)
}

async fn append_guarded_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    request: WorkflowGuardedAppendRequest<'_>,
    step_id: &str,
) -> Result<Option<AppendWrite>, WorkflowGuardedAppendError> {
    if let Some(fence) = request.fence {
        assert_write_fence(tx, fence, "appendWorkflowRunEntries").await?;
    }
    let select = format!(
        "SELECT header FROM {RUNS_TABLE} WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE"
    );
    let run = sqlx::query(&select)
        .bind(request.workflow_name)
        .bind(request.run_id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(run) = run else {
        check_missing_guard(request)?;
        return Ok(None);
    };
    let Json(header): Json<Map<String, Value>> = run.try_get("header")?;
    if !matches_expected_status(header.get("status"), request.expected_status) {
        return Ok(None);
    }
    let previous = request
        .start_guard
        .and_then(|guard| guard.previous_step)
        .filter(|previous| previous.step_id != step_id);
    let ids = [
        step_id,
        previous.map_or(step_id, |previous| previous.step_id),
    ];
    let stored = load_steps_in_transaction(
        tx,
        request.workflow_name,
        request.run_id,
        &ids[..1 + usize::from(previous.is_some())],
    )
    .await?;
    let decision = decide_guard(
        step_id,
        &stored,
        request.start_guard,
        request.completion_guard,
    );
    if let Err(mut conflict) = decision {
        enrich_completed_conflict(tx, request, &mut conflict).await?;
        return Err(WorkflowGuardedAppendError::Conflict(conflict));
    }
    let steps = prepare_steps(request, step_id, &stored);
    let prune_only = request
        .completion_guard
        .is_some_and(|guard| guard.prune_only);
    let state = if prune_only { None } else { request.state };
    let state_patch = if prune_only {
        None
    } else {
        request.state_patch
    };
    let entries = journal_entries(
        &steps,
        WorkflowWriteState {
            state,
            state_base: None,
            state_patch,
        },
        false,
        request.step_patches,
    );
    let append = HeaderlessAppend {
        workflow_name: request.workflow_name,
        run_id: request.run_id,
        entries: &entries,
        state_write: state_columns_write_json(state, false, state_patch, false),
        request_context: if prune_only {
            None
        } else {
            request.request_context
        },
        start_state_seq: request.start_state_seq,
        expected_status: None,
    };
    Ok(append_without_header_in_transaction(tx, append).await?)
}

fn check_missing_guard(
    request: WorkflowGuardedAppendRequest<'_>,
) -> Result<(), WorkflowGuardedAppendError> {
    if request.start_guard.is_some() || request.completion_guard.is_some() {
        return Err(Box::new(WorkflowStepConflictError::new(
            WorkflowStepConflictReason::Missing,
            None,
        ))
        .into());
    }
    Ok(())
}

/// Pure upstream guard decision, shared with v1 snapshot writers.
pub(crate) fn decide_guard(
    step_id: &str,
    stored_steps: &Map<String, Value>,
    start_guard: Option<WorkflowStepStartGuard<'_>>,
    completion_guard: Option<WorkflowStepCompletionGuard<'_>>,
) -> Result<(), Box<WorkflowStepConflictError>> {
    let Some(event_id) = start_guard
        .map(|guard| guard.event_id)
        .or_else(|| completion_guard.map(|guard| guard.event_id))
    else {
        return Ok(());
    };
    let stored = stored_steps.get(step_id);
    let started_by = stored.and_then(|result| result.pointer("/metadata/startedBy"));
    let has_result = stored.is_some_and(js_truthy);
    if has_result && !started_by.is_some_and(js_truthy) {
        return Ok(());
    }
    let status = stored
        .and_then(|result| result.get("status"))
        .and_then(Value::as_str);
    let reason = if started_by.and_then(Value::as_str) == Some(event_id) {
        if completion_guard.is_some_and(|guard| guard.prune_only) {
            if status == Some("success") {
                return Ok(());
            }
            WorkflowStepConflictReason::Stale
        } else if status == Some("running") {
            return Ok(());
        } else if stored
            .and_then(|result| result.pointer("/metadata/__continuationStarted"))
            .is_some_and(js_truthy)
        {
            WorkflowStepConflictReason::Stale
        } else {
            WorkflowStepConflictReason::Completed
        }
    } else {
        if let Some(guard) = start_guard {
            let restart_pending = stored
                .and_then(|result| result.pointer("/metadata/__restartPending"))
                == Some(&Value::Bool(true));
            let expected_matches = match (started_by, guard.expected_started_by) {
                (None, None) => true,
                (Some(Value::String(started_by)), Some(expected)) => started_by == expected,
                _ => false,
            };
            if (!has_result && guard.expected_started_by.is_none())
                || (has_result
                    && (status != Some("running") || restart_pending)
                    && expected_matches)
            {
                return Ok(());
            }
        }
        WorkflowStepConflictReason::Stale
    };
    Err(Box::new(WorkflowStepConflictError::new(
        reason,
        stored.cloned(),
    )))
}

async fn enrich_completed_conflict(
    tx: &mut Transaction<'_, Postgres>,
    request: WorkflowGuardedAppendRequest<'_>,
    conflict: &mut WorkflowStepConflictError,
) -> Result<(), WorkflowGuardedAppendError> {
    if conflict.reason != WorkflowStepConflictReason::Completed {
        return Ok(());
    }
    let snapshot =
        load_v2_snapshot_in_transaction(tx, request.workflow_name, request.run_id).await?;
    conflict.stored_request_context = snapshot
        .as_ref()
        .and_then(|value| value.get("requestContext"))
        .and_then(Value::as_object)
        .cloned();
    conflict.stored_snapshot = snapshot;
    Ok(())
}

pub(crate) fn prepare_steps(
    request: WorkflowGuardedAppendRequest<'_>,
    step_id: &str,
    stored: &Map<String, Value>,
) -> Map<String, Value> {
    let prune_only = request
        .completion_guard
        .is_some_and(|guard| guard.prune_only);
    let mut steps = Map::new();
    if let Some(result) = request.steps.get(step_id) {
        let target = if prune_only {
            continuation_result(stored.get(step_id), result)
        } else {
            result.clone()
        };
        steps.insert(step_id.to_owned(), target);
    }
    let previous = request.start_guard.and_then(|guard| guard.previous_step);
    if let Some(previous) = previous.filter(|previous| previous.step_id != step_id)
        && predecessor_can_be_pruned(stored.get(previous.step_id), previous.event_id)
    {
        steps.insert(
            previous.step_id.to_owned(),
            continuation_result(stored.get(previous.step_id), previous.result),
        );
    }
    steps
}

fn predecessor_can_be_pruned(stored: Option<&Value>, event_id: &str) -> bool {
    stored.is_some_and(|result| {
        result.get("status").and_then(Value::as_str) == Some("success")
            && result
                .pointer("/metadata/startedBy")
                .and_then(Value::as_str)
                == Some(event_id)
    })
}

pub(crate) fn continuation_result(stored: Option<&Value>, result: &Value) -> Value {
    let mut output = result.as_object().map_or_else(Map::new, Clone::clone);
    let mut metadata = stored
        .and_then(|value| value.get("metadata"))
        .and_then(Value::as_object)
        .map_or_else(Map::new, Clone::clone);
    if let Some(result_metadata) = result.get("metadata").and_then(Value::as_object) {
        metadata.extend(result_metadata.clone());
    }
    metadata.insert("__continuationStarted".to_owned(), Value::Bool(true));
    output.insert("metadata".to_owned(), Value::Object(metadata));
    Value::Object(output)
}

fn matches_expected_status(status: Option<&Value>, expected: Option<&[String]>) -> bool {
    let Some(expected) = expected else {
        return true;
    };
    status
        .and_then(Value::as_str)
        .is_some_and(|status| expected.iter().any(|item| item == status))
}

impl WorkflowStepConflictError {
    fn new(reason: WorkflowStepConflictReason, stored_result: Option<Value>) -> Self {
        Self {
            code: "WORKFLOW_STEP_CONFLICT",
            reason,
            stored_result,
            stored_request_context: None,
            stored_snapshot: None,
        }
    }
}
