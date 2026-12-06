//! Atomic PostgreSQL writes for storage-v2 workflow state journal entries.

use mastra_contracts::{
    workflow_checkpoint::{StoredStateColumns, WorkflowStateWrite, state_columns_write},
    workflow_journal::StateVersion,
    workflow_state::OwnedPatchOp,
};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgPool, Row, types::Json};
use thiserror::Error;

use crate::{
    workflow_state_reads::{WorkflowStateReadError, load_workflow_run_state},
    workflow_write_fence::{WorkflowWriteFenceError, assert_write_fence},
};

pub use crate::workflow_write_fence::RunWriteFence;

#[derive(Debug, Error)]
pub enum WorkflowStateWriteError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    StateRead(#[from] WorkflowStateReadError),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    #[error("state sequence {0} exceeds PostgreSQL integer range")]
    SequenceOutOfRange(u64),
    #[error("state size {0} exceeds PostgreSQL integer range")]
    StateSizeOutOfRange(u64),
    #[error("state write summary missing for a full-state checkpoint")]
    MissingCheckpointStateSize,
    #[error("workflow run {workflow_name}/{run_id} is not stored")]
    MissingRun {
        workflow_name: String,
        run_id: String,
    },
}

/// A full state snapshot, or a patch draft based on a particular state version.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(untagged)]
pub enum WorkflowRunStateDraft<'a> {
    Full {
        state: &'a Value,
    },
    Delta {
        #[serde(serialize_with = "serialize_draft_version")]
        on: &'a StateVersion,
        ops: &'a [OwnedPatchOp],
    },
}

/// Append a full state checkpoint only if `state_seq` is still the run's latest state write.
/// The update and journal append are a single SQL statement; header timestamps are untouched.
///
/// # Errors
/// Returns database failures or a sequence/size outside the PostgreSQL integer range.
pub async fn write_state_checkpoint(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    state_seq: u64,
    state: &Value,
) -> Result<(), WorkflowStateWriteError> {
    let state_seq = postgres_sequence(state_seq)?;
    let columns = state_columns_write(
        WorkflowStateWrite {
            state: Some(state),
            ..WorkflowStateWrite::default()
        },
        false,
    )
    .ok_or(WorkflowStateWriteError::MissingCheckpointStateSize)?;
    let state_bytes = match columns.state_bytes {
        Some(bytes) => {
            i32::try_from(bytes).map_err(|_| WorkflowStateWriteError::StateSizeOutOfRange(bytes))?
        }
        None => return Err(WorkflowStateWriteError::StateSizeOutOfRange(u64::MAX)),
    };
    sqlx::query(
        r#"WITH h AS (
            UPDATE public.mastra_workflow_runs AS r
            SET "lastSeq" = r."lastSeq" + 1,
                "stateSeq" = r."lastSeq" + 1,
                "statePatchCount" = 0,
                "statePatchBytes" = 0,
                "stateBytes" = $4::int
            WHERE r.workflow_name = $1 AND r.run_id = $2 AND r."stateSeq" = $3::int
            RETURNING r."lastSeq"
        )
        INSERT INTO public.mastra_workflow_run_entries
            (workflow_name, run_id, seq, kind, step_id, payload)
        SELECT $1, $2, h."lastSeq", 'state', NULL, $5::jsonb FROM h"#,
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(state_seq)
    .bind(state_bytes)
    .bind(Json(state))
    .execute(pool)
    .await?;
    Ok(())
}

/// Append a state draft and advance the journal sequence atomically.
/// A provided fence is checked and held in the same transaction as the append.
///
/// # Errors
/// Returns database/fence failures, an absent run, or a sequence outside PostgreSQL's range.
pub async fn append_workflow_run_state_draft(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    fence: Option<RunWriteFence<'_>>,
    draft: WorkflowRunStateDraft<'_>,
) -> Result<u64, WorkflowStateWriteError> {
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_write_fence(&mut tx, fence, "appendWorkflowRunStateDraft").await?;
    }
    let row = sqlx::query(
        r#"WITH h AS (
            UPDATE public.mastra_workflow_runs
            SET "lastSeq" = "lastSeq" + 1, "stateShared" = true
            WHERE workflow_name = $1 AND run_id = $2
            RETURNING "lastSeq"
        )
        INSERT INTO public.mastra_workflow_run_entries
            (workflow_name, run_id, seq, kind, step_id, payload)
        SELECT $1, $2, h."lastSeq", 'state-draft', NULL, $3::jsonb FROM h
        RETURNING seq"#,
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(Json(draft))
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Err(WorkflowStateWriteError::MissingRun {
            workflow_name: workflow_name.to_owned(),
            run_id: run_id.to_owned(),
        });
    };
    let seq = row.try_get::<i32, _>("seq")?;
    let seq =
        u64::try_from(seq).map_err(|_| WorkflowStateWriteError::SequenceOutOfRange(u64::MAX))?;
    tx.commit().await?;
    Ok(seq)
}

/// Checkpoint state after a committed append when its persisted summary is due.
/// Rebuilds the exact state version outside the write lock; a concurrent later state write makes
/// the checkpoint update a no-op through its state-sequence predicate.
///
/// Returns `true` only when checkpointing was due and the run still existed for the read.
/// Errors are returned to the caller so the caller can log them without hiding them here.
pub async fn checkpoint_state_if_due(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    columns: StoredStateColumns,
) -> Result<bool, WorkflowStateWriteError> {
    if !mastra_contracts::workflow_checkpoint::is_state_checkpoint_due(columns) {
        return Ok(false);
    }
    let Some(state) =
        load_workflow_run_state(pool, workflow_name, run_id, Some(columns.state_seq), None).await?
    else {
        return Ok(false);
    };
    write_state_checkpoint(pool, workflow_name, run_id, columns.state_seq, &state).await?;
    Ok(true)
}

fn serialize_draft_version<S: serde::Serializer>(
    on: &StateVersion,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Version {
        seq: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        draft: Option<bool>,
    }
    Version {
        seq: on.seq,
        draft: on.draft.then_some(true),
    }
    .serialize(serializer)
}

fn postgres_sequence(sequence: u64) -> Result<i32, WorkflowStateWriteError> {
    i32::try_from(sequence).map_err(|_| WorkflowStateWriteError::SequenceOutOfRange(sequence))
}
