//! Number and compact workflow journal entries under the run row lock.

use mastra_contracts::{
    workflow_checkpoint::{StateColumnsWrite, StoredStateColumns, state_columns_write_json},
    workflow_write_inputs::{JournalWriteEntry, WorkflowWriteState, journal_entries},
};
use serde_json::{Map, Value};
use sqlx::{PgExecutor, PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use crate::{
    workflow_json::{WorkflowJsonError, encode_pg_json},
    workflow_state_writes::checkpoint_state_if_due,
    workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_write_fence},
};

/// Supplying a header allows a new run to be created. An existing run keeps its token.
#[derive(Clone, Copy, Debug)]
pub struct AppendHeader<'a> {
    pub header: &'a Map<String, Value>,
    pub resource_id: Option<&'a str>,
    pub thread_id: Option<&'a str>,
}

#[derive(Clone, Copy, Debug)]
pub struct WorkflowAppendRequest<'a> {
    pub workflow_name: &'a str,
    pub run_id: &'a str,
    pub header: Option<AppendHeader<'a>>,
    pub steps: &'a Map<String, Value>,
    pub step_patches: &'a Map<String, Value>,
    pub state: Option<&'a Value>,
    pub state_patch: Option<&'a Value>,
    pub request_context: Option<&'a Map<String, Value>>,
    pub start_state_seq: Option<i32>,
    pub expected_status: Option<&'a [String]>,
    pub fence: Option<RunWriteFence<'a>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowAppendResult {
    pub last_seq: i32,
    pub run_token: String,
}

#[derive(Debug, Error)]
pub enum WorkflowAppendError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    #[error(transparent)]
    Json(#[from] WorkflowJsonError),
    #[error("workflow append count or size exceeds the PostgreSQL integer range")]
    CountOrSizeOutOfRange(#[from] std::num::TryFromIntError),
}

pub(crate) struct HeaderlessAppend<'a> {
    pub(crate) workflow_name: &'a str,
    pub(crate) run_id: &'a str,
    pub(crate) entries: &'a [JournalWriteEntry<'a>],
    pub(crate) state_write: Option<StateColumnsWrite>,
    pub(crate) request_context: Option<&'a Map<String, Value>>,
    pub(crate) start_state_seq: Option<i32>,
    pub(crate) expected_status: Option<&'a [String]>,
}

pub(crate) struct AppendWrite {
    pub(crate) last_seq: i32,
    pub(crate) run_token: String,
    pub(crate) state_columns: StoredStateColumns,
}

/// Append changes atomically and return the new sequence, before any post-commit compaction.
/// Missing header-less runs or status mismatches return `None` without writing.
/// Header upserts check status only on conflicts; their optional `request_context` is ignored.
pub async fn append_workflow_run_entries(
    pool: &PgPool,
    request: WorkflowAppendRequest<'_>,
) -> Result<Option<WorkflowAppendResult>, WorkflowAppendError> {
    let mut tx = match request.fence {
        Some(fence) => {
            let mut tx = pool.begin().await?;
            assert_write_fence(&mut tx, fence, "appendWorkflowRunEntries").await?;
            Some(tx)
        }
        None => None,
    };
    let entries = journal_entries(
        request.steps,
        WorkflowWriteState {
            state: request.state,
            state_base: None,
            state_patch: request.state_patch,
        },
        false,
        request.step_patches,
    );
    let append = HeaderlessAppend {
        workflow_name: request.workflow_name,
        run_id: request.run_id,
        entries: &entries,
        state_write: state_columns_write_json(request.state, false, request.state_patch, false),
        request_context: request.request_context,
        start_state_seq: request.start_state_seq,
        expected_status: request.expected_status,
    };
    let write = match &mut tx {
        Some(tx) => execute_append(&mut **tx, append, request.header).await?,
        None => execute_append(pool, append, request.header).await?,
    };
    if let Some(tx) = tx {
        tx.commit().await?;
    }
    let Some(write) = write else { return Ok(None) };
    if request.header.is_none() {
        checkpoint_after_append(
            pool,
            request.workflow_name,
            request.run_id,
            write.state_columns,
        )
        .await;
    }
    Ok(Some(WorkflowAppendResult {
        last_seq: write.last_seq,
        run_token: write.run_token,
    }))
}

/// The caller handles fencing and any guarded read before this append.
pub(crate) async fn append_without_header_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    append: HeaderlessAppend<'_>,
) -> Result<Option<AppendWrite>, WorkflowAppendError> {
    execute_append(&mut **tx, append, None).await
}

pub(crate) async fn checkpoint_after_append(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    columns: StoredStateColumns,
) {
    if let Err(error) = checkpoint_state_if_due(pool, workflow_name, run_id, columns).await {
        log::warn!("failed to checkpoint storage v2 workflow {workflow_name}/{run_id}: {error}");
    }
}

async fn execute_append<'e>(
    executor: impl PgExecutor<'e>,
    append: HeaderlessAppend<'_>,
    header: Option<AppendHeader<'_>>,
) -> Result<Option<AppendWrite>, WorkflowAppendError> {
    let (query, json) = match header {
        Some(header) => (WITH_HEADER, Some(encode_pg_json(header.header)?)),
        None => (
            WITHOUT_HEADER,
            append.request_context.map(encode_pg_json).transpose()?,
        ),
    };
    let count = i32::try_from(append.entries.len())?;
    let (reset, state_bytes, patches, patch_bytes) = match append.state_write {
        Some(write) => (
            Some(write.reset),
            write.state_bytes.map(i32::try_from).transpose()?,
            i32::try_from(write.patch_count)?,
            i32::try_from(write.patch_bytes)?,
        ),
        None => (None, None, 0, 0),
    };
    let query = sqlx::query(query)
        .bind(append.workflow_name)
        .bind(append.run_id)
        .bind(count)
        .bind(json)
        .bind(append.start_state_seq)
        .bind(reset)
        .bind(state_bytes)
        .bind(patches)
        .bind(patch_bytes)
        .bind(encode_pg_json(append.entries)?)
        .bind(append.expected_status);
    let query = match header {
        Some(header) => query.bind(header.resource_id).bind(header.thread_id),
        None => query,
    };
    let row = query.fetch_optional(executor).await?;
    row.map(|row| {
        Ok(AppendWrite {
            last_seq: row.try_get("lastSeq")?,
            run_token: row.try_get("runToken")?,
            state_columns: StoredStateColumns {
                state_seq: u64::try_from(row.try_get::<i32, _>("stateSeq")?)?,
                state_patch_count: u64::try_from(row.try_get::<i32, _>("statePatchCount")?)?,
                state_patch_bytes: u64::try_from(row.try_get::<i32, _>("statePatchBytes")?)?,
                state_bytes: row
                    .try_get::<Option<i32>, _>("stateBytes")?
                    .map(u64::try_from)
                    .transpose()?,
            },
        })
    })
    .transpose()
}

// Both statements depend on the run-row write before touching entries. Old rows are visible
// to compaction in the statement snapshot; concurrent writes that commit while we wait keep
// their (now superseded) rows until the next replacement.
macro_rules! append_sql {
    ($run_write:literal, $seq:literal) => {
        concat!(r#"WITH h AS ("#, $run_write, r#",
            "stateSeq" = CASE WHEN $6::boolean IS NULL THEN r."stateSeq" ELSE "#, $seq, r#" END,
            "statePatchCount" = CASE WHEN $6::boolean THEN 0 ELSE r."statePatchCount" END + $8::int,
            "statePatchBytes" = CASE WHEN $6::boolean THEN 0 ELSE r."statePatchBytes" END + $9::int,
            "stateBytes" = CASE WHEN $6::boolean THEN $7::int ELSE r."stateBytes" END,
            "updatedAt" = statement_timestamp(), "updatedAtZ" = statement_timestamp()
            WHERE r.workflow_name = $1 AND r.run_id = $2
                AND ($11::text[] IS NULL OR r.status = ANY($11::text[]))
            RETURNING "lastSeq", "runToken", "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes"
        ), entries AS (
            SELECT elem, ord FROM jsonb_array_elements($10::jsonb) WITH ORDINALITY AS e(elem, ord)
        ), inserted AS (
            INSERT INTO public.mastra_workflow_run_entries
                (workflow_name, run_id, seq, kind, step_id, payload, first_seq)
            SELECT $1, $2, h."lastSeq" - $3::int + e.ord, e.elem ->> 'kind', e.elem ->> 'step_id', e.elem -> 'payload',
                CASE WHEN e.elem ->> 'kind' = 'step' THEN (
                    SELECT MIN(COALESCE(o.first_seq, o.seq)) FROM public.mastra_workflow_run_entries o
                    WHERE o.workflow_name = $1 AND o.run_id = $2 AND o.kind = 'step' AND o.step_id = e.elem ->> 'step_id'
                ) END
            FROM h CROSS JOIN entries e
        ), compacted AS (
            DELETE FROM public.mastra_workflow_run_entries o USING h
            WHERE o.workflow_name = $1 AND o.run_id = $2 AND o.kind IN ('step', 'step-patch')
              AND o.step_id IN (SELECT elem ->> 'step_id' FROM entries WHERE elem ->> 'kind' = 'step')
        ) SELECT * FROM h"#)
    }
}

const WITH_HEADER: &str = append_sql!(
    r#"
    INSERT INTO public.mastra_workflow_runs AS r (
        workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq", "startStateSeq", "stateShared",
        "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ"
    ) VALUES (
        $1, $2, $12, $13, $4::jsonb ->> 'status', $4::jsonb, $3::int, COALESCE($5::int, 0), false,
        CASE WHEN $6::boolean IS NULL THEN 0 ELSE $3::int END, $8::int, $9::int,
        CASE WHEN $6::boolean THEN $7::int END, gen_random_uuid()::text,
        statement_timestamp(), statement_timestamp(), statement_timestamp(), statement_timestamp()
    ) ON CONFLICT (workflow_name, run_id) DO UPDATE SET
        "resourceId" = COALESCE(EXCLUDED."resourceId", r."resourceId"), "threadId" = EXCLUDED."threadId",
        status = EXCLUDED.status, header = EXCLUDED.header, "lastSeq" = r."lastSeq" + EXCLUDED."lastSeq",
        "startStateSeq" = COALESCE($5::int, r."startStateSeq")"#,
    r#"r."lastSeq" + EXCLUDED."lastSeq""#
);

const WITHOUT_HEADER: &str = append_sql!(
    r#"
    UPDATE public.mastra_workflow_runs AS r SET
        "lastSeq" = r."lastSeq" + $3::int,
        header = CASE WHEN $4::jsonb IS NULL THEN r.header ELSE jsonb_set(r.header, '{requestContext}',
            CASE WHEN jsonb_typeof(r.header -> 'requestContext') = 'object' THEN r.header -> 'requestContext'
                ELSE '{}'::jsonb END || $4::jsonb) END,
        "startStateSeq" = COALESCE($5::int, r."startStateSeq")"#,
    r#"r."lastSeq" + $3::int"#
);
