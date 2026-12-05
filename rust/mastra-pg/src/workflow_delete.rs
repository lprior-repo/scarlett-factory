//! Delete workflow runs without crossing workflow-name ownership boundaries.

use std::collections::{HashMap, hash_map::Entry};

use mastra_contracts::workflow_journal::StateRef;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction, types::Json};
use thiserror::Error;

use crate::{
    WorkflowStorageVersion,
    workflow_json::{WorkflowJsonError, encode_pg_json},
    workflow_state_reads::{WorkflowStateReadError, load_referenced_state},
    workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_write_fence},
};

#[derive(Debug, Error)]
pub enum WorkflowDeleteError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    #[error(transparent)]
    State(#[from] WorkflowStateReadError),
    #[error(transparent)]
    Json(#[from] WorkflowJsonError),
}

/// Delete a v1 snapshot, a v2 run and journal, or both when the version is unspecified.
/// Run ownership records are deliberately retained. All v2 removal and child detachment is atomic.
pub async fn delete_workflow_run_by_id(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    storage_version: Option<WorkflowStorageVersion>,
    fence: Option<RunWriteFence<'_>>,
) -> Result<(), WorkflowDeleteError> {
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_write_fence(&mut tx, fence, "deleteWorkflowRunById").await?;
    }
    match storage_version {
        Some(WorkflowStorageVersion::V1) => delete_snapshot(&mut tx, workflow_name, run_id).await?,
        version => {
            if lock_state_owner(&mut tx, workflow_name, run_id).await? {
                detach_shared_state_children(&mut tx, workflow_name, run_id).await?;
            }
            delete_v2_run(&mut tx, workflow_name, run_id).await?;
            if version.is_none() {
                delete_snapshot(&mut tx, workflow_name, run_id).await?;
            }
        }
    }
    tx.commit().await?;
    Ok(())
}

/// Delete one bounded batch of v2 runs older than `cutoff`, including their entries.
/// Rows held by concurrent writers are skipped. Ownership records and v1 snapshots are untouched.
pub async fn prune_workflow_runs_batch(
    pool: &PgPool,
    cutoff: &str,
    limit: i64,
) -> Result<u64, WorkflowDeleteError> {
    let mut tx = pool.begin().await?;
    let doomed = sqlx::query(
        r#"SELECT workflow_name, run_id, "stateShared" FROM public.mastra_workflow_runs
           WHERE "updatedAtZ" < $1::timestamptz ORDER BY "updatedAtZ" LIMIT $2 FOR UPDATE SKIP LOCKED"#,
    )
    .bind(cutoff)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    if doomed.is_empty() {
        tx.commit().await?;
        return Ok(0);
    }
    let targets = doomed
        .iter()
        .map(|row| {
            Ok((
                row.try_get::<String, _>("workflow_name")?,
                row.try_get::<String, _>("run_id")?,
                row.try_get::<bool, _>("stateShared")?,
            ))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    for (workflow_name, run_id, state_shared) in &targets {
        if *state_shared {
            detach_shared_state_children(&mut tx, workflow_name, run_id).await?;
        }
    }
    let workflows = targets
        .iter()
        .map(|target| target.0.as_str())
        .collect::<Vec<_>>();
    let run_ids = targets
        .iter()
        .map(|target| target.1.as_str())
        .collect::<Vec<_>>();
    let deleted = sqlx::query(
        r#"WITH doomed AS (
             SELECT * FROM unnest($1::text[], $2::text[]) AS d(workflow_name, run_id)
           ), entries AS (
             DELETE FROM public.mastra_workflow_run_entries e USING doomed d
             WHERE e.workflow_name = d.workflow_name AND e.run_id = d.run_id
           )
           DELETE FROM public.mastra_workflow_runs r USING doomed d
           WHERE r.workflow_name = d.workflow_name AND r.run_id = d.run_id"#,
    )
    .bind(&workflows)
    .bind(&run_ids)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(deleted)
}

async fn lock_state_owner(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<bool, sqlx::Error> {
    let shared = sqlx::query_scalar::<_, bool>(
        r#"SELECT "stateShared" FROM public.mastra_workflow_runs
           WHERE workflow_name = $1 AND run_id = $2 FOR UPDATE"#,
    )
    .bind(workflow_name)
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(shared.unwrap_or(false))
}

async fn detach_shared_state_children(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<(), WorkflowDeleteError> {
    let children = sqlx::query(
        r#"SELECT workflow_name, run_id, seq, payload FROM public.mastra_workflow_run_entries
           WHERE kind = 'state-base' AND (payload ->> 'workflowName', payload ->> 'runId') = ($1, $2)"#,
    )
    .bind(workflow_name)
    .bind(run_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut versions = HashMap::new();
    for child in children {
        let child_workflow = child.try_get::<String, _>("workflow_name")?;
        let child_run = child.try_get::<String, _>("run_id")?;
        let seq = child.try_get::<i32, _>("seq")?;
        let Json(reference): Json<StateRef> = child.try_get("payload")?;
        let state = match versions.entry((reference.seq, reference.draft)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let state = load_referenced_state(tx, &reference)
                    .await?
                    .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
                entry.insert(encode_pg_json(&state)?)
            }
        };
        sqlx::query(
            r#"UPDATE public.mastra_workflow_run_entries SET kind = 'state', payload = $4::jsonb
               WHERE workflow_name = $1 AND run_id = $2 AND seq = $3"#,
        )
        .bind(child_workflow)
        .bind(child_run)
        .bind(seq)
        .bind(state.as_str())
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn delete_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_name)
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn delete_v2_run(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "DELETE FROM public.mastra_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_name)
    .bind(run_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(workflow_name)
        .bind(run_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}
