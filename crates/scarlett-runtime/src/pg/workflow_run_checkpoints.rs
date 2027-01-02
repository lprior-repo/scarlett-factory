use scarlett_core::contracts::{
    workflow_checkpoint::{StateColumnsWrite, state_columns_write_json},
    workflow_recovery::DEFAULT_LEASE_TTL_MS,
    workflow_write_inputs::{WorkflowWriteState, journal_entries},
};
use serde_json::{Map, Value};
use sqlx::{Acquire, PgPool, Postgres, Row, Transaction};
use thiserror::Error;

pub use crate::pg::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError};
use crate::pg::{
    workflow_owner_leases::{
        claim_run_ownership_in_tx, lock_run_ownership_claim, release_run_ownership_in_tx,
    },
    workflow_run_guard::lock_workflow_run,
    workflow_write_fence::assert_write_fence,
};

#[derive(Clone, Copy, Debug)]
pub struct WorkflowRunCheckpointRequest<'a> {
    pub workflow_name: &'a str,
    pub run_id: &'a str,
    pub resource_id: Option<&'a str>,
    pub project_id: Option<&'a str>,
    pub thread_id: Option<&'a str>,
    pub header: &'a Value,
    pub steps: &'a Map<String, Value>,
    pub state: Option<&'a Value>,
    pub state_base: Option<&'a Value>,
    pub state_patch: Option<&'a Value>,
    pub expected_status: Option<&'a [String]>,
    pub fence: Option<RunWriteFence<'a>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowRunCheckpointResult {
    pub last_seq: i32,
    pub run_token: String,
}

#[derive(Debug, Error)]
pub enum WorkflowRunCheckpointError {
    #[error("PostgreSQL workflow checkpoint write failed")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    #[error("workflow checkpoint base version is malformed")]
    InvalidBase,
    #[error("workflow checkpoint requires a non-empty project scope")]
    InvalidProject,
    #[error("engine-pinned workflow runs require a valid fence and cannot be canceled")]
    PinnedRunRequiresFence,
    #[error("workflow checkpoint base version {seq} is not stored in {workflow_name}/{run_id}")]
    MissingBase {
        workflow_name: String,
        run_id: String,
        seq: i32,
    },
    #[error("workflow checkpoint failed and its savepoint could not be rolled back: {rollback}")]
    Rollback {
        #[source]
        write: Box<WorkflowRunCheckpointError>,
        rollback: sqlx::Error,
    },
}

#[derive(Clone, Copy)]
struct BaseRef<'a> {
    workflow_name: &'a str,
    run_id: &'a str,
    seq: i32,
    draft: bool,
}

fn base_ref<'a>(
    state: Option<&'a Value>,
    state_base: Option<&'a Value>,
) -> Result<Option<BaseRef<'a>>, WorkflowRunCheckpointError> {
    let Some(base) = state.is_none().then_some(state_base).flatten() else {
        return Ok(None);
    };
    if base.is_null() {
        return Ok(None);
    }
    let workflow_name = base
        .get("workflowName")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or(WorkflowRunCheckpointError::InvalidBase)?;
    let run_id = base
        .get("runId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or(WorkflowRunCheckpointError::InvalidBase)?;
    let seq = base
        .get("seq")
        .and_then(Value::as_i64)
        .filter(|value| *value >= 0)
        .and_then(|value| i32::try_from(value).ok())
        .ok_or(WorkflowRunCheckpointError::InvalidBase)?;
    let draft = match base.get("draft") {
        None => false,
        Some(value) => value
            .as_bool()
            .ok_or(WorkflowRunCheckpointError::InvalidBase)?,
    };
    Ok(Some(BaseRef {
        workflow_name,
        run_id,
        seq,
        draft,
    }))
}

async fn lock_base(
    tx: &mut Transaction<'_, Postgres>,
    base: BaseRef<'_>,
) -> Result<Option<i32>, sqlx::Error> {
    sqlx::query_scalar::<_, i32>(
        "SELECT \"lastSeq\" FROM public.scarlett_workflow_runs \
         WHERE workflow_name = $1 AND run_id = $2 FOR KEY SHARE",
    )
    .bind(base.workflow_name)
    .bind(base.run_id)
    .fetch_optional(&mut **tx)
    .await
}

async fn base_is_stored(
    tx: &mut Transaction<'_, Postgres>,
    base: BaseRef<'_>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_run_entries \
         WHERE workflow_name = $1 AND run_id = $2 AND \
         CASE WHEN $4::boolean THEN kind = 'state-draft' AND seq = $3 \
              ELSE kind IN ('state', 'state-base') AND seq <= $3 END)",
    )
    .bind(base.workflow_name)
    .bind(base.run_id)
    .bind(base.seq)
    .bind(base.draft)
    .fetch_one(&mut **tx)
    .await
}

async fn upsert_run(
    tx: &mut Transaction<'_, Postgres>,
    request: WorkflowRunCheckpointRequest<'_>,
    entry_count: i32,
    state_write: Option<StateColumnsWrite>,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    let (reset, patch_count, patch_bytes) = match state_write {
        Some(write) => (
            Some(write.reset),
            i32::try_from(write.patch_count).map_err(|_| {
                sqlx::Error::Protocol("workflow checkpoint patch count exceeds i32".to_owned())
            })?,
            i32::try_from(write.patch_bytes).map_err(|_| {
                sqlx::Error::Protocol("workflow checkpoint patch size exceeds i32".to_owned())
            })?,
        ),
        None => (None, 0, 0),
    };
    let state_bytes = match state_write {
        Some(write) => write
            .state_bytes
            .map(i32::try_from)
            .transpose()
            .map_err(|_| {
                sqlx::Error::Protocol("workflow checkpoint state size exceeds i32".to_owned())
            })?,
        None => None,
    };
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_runs AS r \
         (workflow_name, run_id, \"resourceId\", \"project_id\", \"threadId\", status, header, \"lastSeq\", \
          \"startStateSeq\", \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
          \"stateBytes\", \"runToken\", \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") \
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8, false, \
         CASE WHEN $9::boolean IS NULL THEN 0 ELSE $8 END, $11, $12, \
         CASE WHEN $9::boolean THEN $10 ELSE NULL END, gen_random_uuid()::text, \
         statement_timestamp(), statement_timestamp(), statement_timestamp(), statement_timestamp()) \
        ON CONFLICT (workflow_name, run_id) DO UPDATE SET \
         \"resourceId\" = COALESCE(EXCLUDED.\"resourceId\", r.\"resourceId\"), \
         \"threadId\" = EXCLUDED.\"threadId\", status = EXCLUDED.status, header = EXCLUDED.header, \
         \"lastSeq\" = r.\"lastSeq\" + EXCLUDED.\"lastSeq\", \
         \"startStateSeq\" = r.\"lastSeq\" + EXCLUDED.\"lastSeq\", \
         \"stateSeq\" = CASE WHEN $9::boolean IS NULL THEN r.\"stateSeq\" ELSE r.\"lastSeq\" + EXCLUDED.\"lastSeq\" END, \
         \"statePatchCount\" = CASE WHEN $9::boolean THEN 0 ELSE r.\"statePatchCount\" END + $11, \
         \"statePatchBytes\" = CASE WHEN $9::boolean THEN 0 ELSE r.\"statePatchBytes\" END + $12, \
         \"stateBytes\" = CASE WHEN $9::boolean THEN $10 ELSE r.\"stateBytes\" END, \
         \"updatedAt\" = EXCLUDED.\"updatedAt\", \"updatedAtZ\" = EXCLUDED.\"updatedAtZ\" \
        WHERE r.project_id IS NOT NULL AND r.project_id = EXCLUDED.project_id \
          AND ($13::text[] IS NULL OR r.status = ANY($13)) \
          AND (r.header ->> 'scarlettEngine' IS DISTINCT FROM 'scarlett-v1' \
               OR ($14::boolean AND r.status <> 'canceled')) \
         RETURNING \"lastSeq\", \"stateShared\", \"runToken\"",
    )
    .bind(request.workflow_name)
    .bind(request.run_id)
    .bind(request.resource_id)
    .bind(request.project_id)
    .bind(request.thread_id)
    .bind(request.header.get("status").and_then(Value::as_str))
    .bind(sqlx::types::Json(request.header))
    .bind(entry_count)
    .bind(reset)
    .bind(state_bytes)
    .bind(patch_count)
    .bind(patch_bytes)
    .bind(request.expected_status)
    .bind(request.fence.is_some())
    .fetch_optional(&mut **tx)
    .await
}

async fn insert_entries(
    tx: &mut Transaction<'_, Postgres>,
    request: WorkflowRunCheckpointRequest<'_>,
    entries: &[scarlett_core::contracts::workflow_write_inputs::JournalWriteEntry<'_>],
    last_seq: i32,
    entry_count: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_run_entries \
         (workflow_name, run_id, seq, kind, step_id, payload) \
         SELECT $1, $2, $3 - $4 + e.ord::int, \
                e.elem ->> 'kind', e.elem ->> 'step_id', e.elem -> 'payload' \
         FROM jsonb_array_elements($5::jsonb) WITH ORDINALITY AS e(elem, ord)",
    )
    .bind(request.workflow_name)
    .bind(request.run_id)
    .bind(last_seq)
    .bind(entry_count)
    .bind(sqlx::types::Json(entries))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn write_workflow_run_checkpoint(
    pool: &PgPool,
    request: WorkflowRunCheckpointRequest<'_>,
) -> Result<Option<WorkflowRunCheckpointResult>, WorkflowRunCheckpointError> {
    let mut tx = pool.begin().await?;
    let result = write_workflow_run_checkpoint_in_tx(&mut tx, request).await?;
    if result.is_some() {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    Ok(result)
}

pub async fn write_workflow_run_checkpoint_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    request: WorkflowRunCheckpointRequest<'_>,
) -> Result<Option<WorkflowRunCheckpointResult>, WorkflowRunCheckpointError> {
    let mut savepoint = tx.begin().await?;
    match write_checkpoint(&mut savepoint, request).await {
        Ok(Some(result)) => {
            savepoint.commit().await?;
            Ok(Some(result))
        }
        Ok(None) => {
            savepoint.rollback().await?;
            Ok(None)
        }
        Err(write) => match savepoint.rollback().await {
            Ok(()) => Err(write),
            Err(rollback) => Err(WorkflowRunCheckpointError::Rollback {
                write: Box::new(write),
                rollback,
            }),
        },
    }
}

pub async fn try_claim_workflow_checkpoint_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
    owner_id: &str,
) -> Result<Option<i64>, WorkflowRunCheckpointError> {
    let claim =
        claim_run_ownership_in_tx(tx, run_id, owner_id, DEFAULT_LEASE_TTL_MS, false, None).await?;
    Ok(claim
        .record
        .filter(|_| claim.acquired)
        .map(|record| record.generation))
}

pub async fn release_workflow_checkpoint_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    fence: RunWriteFence<'_>,
) -> Result<(), WorkflowRunCheckpointError> {
    if release_run_ownership_in_tx(tx, fence.run_id, fence.generation, fence.owner_id, true).await?
    {
        return Ok(());
    }
    Err(WorkflowWriteFenceError::Conflict {
        run_id: fence.run_id.to_owned(),
        generation: fence.generation,
        owner_id: fence.owner_id.to_owned(),
        operation: "releaseWorkflowCheckpoint",
    }
    .into())
}

pub async fn lock_workflow_run_checkpoint(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    fence: Option<RunWriteFence<'_>>,
) -> Result<(), WorkflowRunCheckpointError> {
    lock_run_ownership_claim(tx, run_id).await?;
    if let Some(fence) = fence {
        assert_write_fence(tx, run_id, fence, "writeWorkflowRunCheckpoint").await?;
    }
    lock_workflow_run(tx, workflow_name, run_id).await?;
    Ok(())
}

async fn write_checkpoint(
    tx: &mut Transaction<'_, Postgres>,
    request: WorkflowRunCheckpointRequest<'_>,
) -> Result<Option<WorkflowRunCheckpointResult>, WorkflowRunCheckpointError> {
    if request
        .project_id
        .is_none_or(|project_id| project_id.is_empty())
    {
        return Err(WorkflowRunCheckpointError::InvalidProject);
    }
    let no_step_patches = Map::new();
    let entries = journal_entries(
        request.steps,
        WorkflowWriteState {
            state: request.state,
            state_base: request.state_base,
            state_patch: request.state_patch,
        },
        true,
        &no_step_patches,
    );
    let entry_count = i32::try_from(entries.len()).map_err(|_| {
        WorkflowRunCheckpointError::Database(sqlx::Error::Protocol(
            "workflow checkpoint entry count exceeds i32".to_owned(),
        ))
    })?;
    let base = base_ref(request.state, request.state_base)?;
    let state_write =
        state_columns_write_json(request.state, base.is_some(), request.state_patch, true);
    if let Some(base) = base.filter(|base| base.run_id != request.run_id) {
        let mut run_ids = [request.run_id, base.run_id];
        run_ids.sort_unstable();
        for run_id in run_ids {
            lock_run_ownership_claim(tx, run_id).await?;
        }
    }
    lock_workflow_run_checkpoint(tx, request.workflow_name, request.run_id, request.fence).await?;
    let base_last_seq = match base {
        Some(base) => lock_base(tx, base).await?,
        None => None,
    };
    let row = upsert_run(tx, request, entry_count, state_write).await?;
    let Some(row) = row else {
        let pinned = sqlx::query_scalar::<_, bool>(
            "SELECT COALESCE((header ->> 'scarlettEngine') = 'scarlett-v1', false) \
             FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(request.workflow_name)
        .bind(request.run_id)
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or(false);
        if pinned {
            return Err(WorkflowRunCheckpointError::PinnedRunRequiresFence);
        }
        return Ok(None);
    };
    let last_seq = row.try_get::<i32, _>("lastSeq")?;
    let state_shared = row.try_get::<bool, _>("stateShared")?;
    let run_token = row.try_get::<String, _>("runToken")?;
    if let Some(base) = base {
        validate_base(tx, base, base_last_seq).await?;
        mark_base_shared(tx, base).await?;
    }
    let preserve_state_history = state_shared
        || base.is_some_and(|base| {
            base.workflow_name == request.workflow_name && base.run_id == request.run_id
        });
    clear_previous_entries(tx, request, preserve_state_history).await?;
    insert_entries(tx, request, &entries, last_seq, entry_count).await?;
    Ok(Some(WorkflowRunCheckpointResult {
        last_seq,
        run_token,
    }))
}

async fn validate_base(
    tx: &mut Transaction<'_, Postgres>,
    base: BaseRef<'_>,
    base_last_seq: Option<i32>,
) -> Result<(), WorkflowRunCheckpointError> {
    let valid = base_last_seq.is_some_and(|last_seq| base.seq <= last_seq)
        && base_is_stored(tx, base).await?;
    if valid {
        return Ok(());
    }
    Err(WorkflowRunCheckpointError::MissingBase {
        workflow_name: base.workflow_name.to_owned(),
        run_id: base.run_id.to_owned(),
        seq: base.seq,
    })
}

async fn mark_base_shared(
    tx: &mut Transaction<'_, Postgres>,
    base: BaseRef<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.scarlett_workflow_runs SET \"stateShared\" = true \
         WHERE workflow_name = $1 AND run_id = $2 AND NOT \"stateShared\"",
    )
    .bind(base.workflow_name)
    .bind(base.run_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn clear_previous_entries(
    tx: &mut Transaction<'_, Postgres>,
    request: WorkflowRunCheckpointRequest<'_>,
    state_shared: bool,
) -> Result<(), sqlx::Error> {
    let kinds = state_shared.then_some(&["step", "step-patch"][..]);
    sqlx::query(
        "DELETE FROM public.scarlett_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2 \
         AND ($3::text[] IS NULL OR kind = ANY($3))",
    )
    .bind(request.workflow_name)
    .bind(request.run_id)
    .bind(kinds)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
