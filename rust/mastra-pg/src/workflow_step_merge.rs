//! Merge a newly produced Core step result with its persisted workflow result.

use std::borrow::Cow;

use mastra_contracts::{
    workflow_checkpoint::state_columns_write_json,
    workflow_write_inputs::{JournalWriteEntry, merge_step_result},
};
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Transaction};
use thiserror::Error;

use crate::{
    workflow_append::{
        AppendWrite, HeaderlessAppend, WorkflowAppendError, append_without_header_in_transaction,
        checkpoint_after_append,
    },
    workflow_step_reads::{WorkflowStepReadError, load_steps_in_transaction},
    workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_write_fence},
};

#[derive(Clone, Copy, Debug)]
pub struct WorkflowStepMergeRequest<'a> {
    pub workflow_name: &'a str,
    pub run_id: &'a str,
    pub step_id: &'a str,
    pub result: &'a Value,
    pub request_context: Option<&'a Map<String, Value>>,
    pub state_patch: Option<&'a Value>,
    pub fence: Option<RunWriteFence<'a>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowStepMergeResult {
    pub last_seq: i32,
    pub result: Value,
}

#[derive(Debug, Error)]
pub enum WorkflowStepMergeError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    #[error(transparent)]
    Append(#[from] WorkflowAppendError),
    #[error(transparent)]
    Steps(#[from] WorkflowStepReadError),
}

/// Merge and append a Core step result under a fenced, locked run transaction.
///
/// Returns `None` when the workflow run does not exist. A due state checkpoint is attempted after
/// commit and cannot change the append sequence returned to the caller.
pub async fn merge_workflow_run_step_result(
    pool: &PgPool,
    request: WorkflowStepMergeRequest<'_>,
) -> Result<Option<WorkflowStepMergeResult>, WorkflowStepMergeError> {
    let mut tx = pool.begin().await?;
    if let Some(fence) = request.fence {
        assert_write_fence(&mut tx, fence, "mergeWorkflowRunStepResult").await?;
    }
    if !lock_run(&mut tx, request.workflow_name, request.run_id).await? {
        tx.commit().await?;
        return Ok(None);
    }
    let step_ids = [request.step_id];
    let latest =
        load_steps_in_transaction(&mut tx, request.workflow_name, request.run_id, &step_ids)
            .await?;
    let merged = merge_step_result(latest.get(request.step_id), request.result);
    let written = append_merged(&mut tx, request, &merged).await?;
    tx.commit().await?;
    checkpoint_after_append(
        pool,
        request.workflow_name,
        request.run_id,
        written.state_columns,
    )
    .await;
    Ok(Some(WorkflowStepMergeResult {
        last_seq: written.last_seq,
        result: merged,
    }))
}

async fn lock_run(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(
        "SELECT 1 FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE",
    )
    .bind(workflow_name)
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?
    .is_some())
}

async fn append_merged(
    tx: &mut Transaction<'_, Postgres>,
    request: WorkflowStepMergeRequest<'_>,
    merged: &Value,
) -> Result<AppendWrite, WorkflowStepMergeError> {
    let entries = [
        JournalWriteEntry {
            kind: "step",
            step_id: Some(request.step_id),
            payload: Some(Cow::Borrowed(merged)),
        },
        JournalWriteEntry {
            kind: "state-patch",
            step_id: None,
            payload: request.state_patch.map(Cow::Borrowed),
        },
    ];
    let state_write = state_columns_write_json(None, false, request.state_patch, false);
    Ok(append_without_header_in_transaction(
        tx,
        HeaderlessAppend {
            workflow_name: request.workflow_name,
            run_id: request.run_id,
            entries: &entries[..1 + usize::from(request.state_patch.is_some())],
            state_write,
            request_context: request.request_context,
            start_state_seq: None,
            expected_status: None,
        },
    )
    .await?
    .ok_or_else(|| {
        sqlx::Error::Protocol("locked workflow run disappeared during step merge".to_owned())
    })?)
}
