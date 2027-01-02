use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use crate::pg::{
    workflow_owner_leases::lock_run_ownership_claim,
    workflow_run_guard::lock_workflow_run,
    workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_write_fence},
};
use crate::workflow::journal::{self, RunKey};

const TERMINAL_STATUSES: [&str; 6] = [
    "success", "failed", "canceled", "tripwire", "bailed", "skipped",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelV2WorkflowRunOutcome {
    Missing,
    Preserved,
    Canceled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowRunResourceScope<'a> {
    Unscoped,
    Exact(Option<&'a str>),
    Project {
        project_id: &'a str,
        resource_id: Option<&'a str>,
    },
}

#[derive(Debug, Error)]
pub enum WorkflowLifecycleError {
    #[error("PostgreSQL workflow lifecycle operation failed")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    #[error("workflow lifecycle operation exceeded its database time budget")]
    Budget,
    #[error("workflow run {workflow_name}/{run_id} is retained because shared state depends on it")]
    SharedLineage {
        workflow_name: String,
        run_id: String,
    },
    #[error("workflow run {workflow_name}/{run_id} still has active owner {owner_id}")]
    ActiveOwner {
        workflow_name: String,
        run_id: String,
        owner_id: String,
    },
}

pub async fn load_v2_workflow_run_status(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    resource_scope: WorkflowRunResourceScope<'_>,
) -> Result<Option<String>, WorkflowLifecycleError> {
    let mut tx = pool.begin().await?;
    set_statement_timeout(&mut tx).await?;
    let (unscoped, resource_id, project_id) = scope_parts(resource_scope);
    let status = sqlx::query_scalar::<_, String>(
        "SELECT status FROM public.scarlett_workflow_runs \
         WHERE workflow_name = $1 AND run_id = $2 \
           AND ($3::boolean OR \"resourceId\" IS NOT DISTINCT FROM $4::text) \
           AND ($5::text IS NULL OR project_id = $5::text)",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(unscoped)
    .bind(resource_id)
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_database_error)?;
    tx.commit().await?;
    Ok(status)
}

pub async fn cancel_v2_workflow_run(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    resource_scope: WorkflowRunResourceScope<'_>,
) -> Result<CancelV2WorkflowRunOutcome, WorkflowLifecycleError> {
    let mut tx = pool.begin().await?;
    set_statement_timeout(&mut tx).await?;
    let outcome =
        cancel_v2_workflow_run_in_tx(&mut tx, workflow_name, run_id, resource_scope).await?;
    tx.commit().await?;
    Ok(outcome)
}

pub async fn cancel_v2_workflow_run_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    resource_scope: WorkflowRunResourceScope<'_>,
) -> Result<CancelV2WorkflowRunOutcome, WorkflowLifecycleError> {
    set_statement_timeout(tx).await?;
    lock_run_ownership_claim(tx, run_id)
        .await
        .map_err(map_database_error)?;
    let (unscoped, resource_id, project_id) = scope_parts(resource_scope);
    if !run_exists(tx, workflow_name, run_id, unscoped, resource_id, project_id).await? {
        return Ok(CancelV2WorkflowRunOutcome::Missing);
    }
    lock_workflow_run(tx, workflow_name, run_id)
        .await
        .map_err(map_database_error)?;
    let row = sqlx::query(
        "SELECT status, header->>'scarlettEngine' AS scarlett_engine, header->>'scarlettDigest' AS scarlett_digest FROM public.scarlett_workflow_runs \
         WHERE workflow_name = $1 AND run_id = $2 \
           AND ($3::boolean OR \"resourceId\" IS NOT DISTINCT FROM $4::text) \
           AND ($5::text IS NULL OR project_id = $5::text) FOR UPDATE",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(unscoped)
    .bind(resource_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_database_error)?;
    let Some(row) = row else {
        return Ok(CancelV2WorkflowRunOutcome::Missing);
    };
    let status: String = row.try_get("status").map_err(map_database_error)?;
    let scarlett_engine: Option<String> =
        row.try_get("scarlett_engine").map_err(map_database_error)?;
    let scarlett_digest: Option<String> =
        row.try_get("scarlett_digest").map_err(map_database_error)?;
    if TERMINAL_STATUSES.contains(&status.as_str()) {
        return Ok(CancelV2WorkflowRunOutcome::Preserved);
    }
    ensure_no_active_owner(tx, workflow_name, run_id).await?;
    if status == "running" && scarlett_engine.as_deref() == Some("scarlett-v1") {
        let digest = scarlett_digest.ok_or_else(|| {
            sqlx::Error::Protocol("scarlett-v1 workflow run is missing scarlettDigest".into())
        })?;
        journal::cancel_locked(
            tx,
            RunKey {
                workflow: workflow_name,
                run: run_id,
                digest: &digest,
            },
        )
        .await
        .map_err(map_database_error)?;
    }
    invalidate_owner_fence(tx, run_id).await?;
    sqlx::query(
        "UPDATE public.scarlett_workflow_runs \
         SET status = 'canceled', header = jsonb_set(header, '{status}', '\"canceled\"'::jsonb, true), \
             \"updatedAt\" = statement_timestamp(), \"updatedAtZ\" = statement_timestamp() \
         WHERE workflow_name = $1 AND run_id = $2 \
           AND ($3::boolean OR \"resourceId\" IS NOT DISTINCT FROM $4::text) \
           AND ($5::text IS NULL OR project_id = $5::text)",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(unscoped)
    .bind(resource_id)
    .bind(project_id)
    .execute(&mut **tx)
    .await
    .map_err(map_database_error)?;
    Ok(CancelV2WorkflowRunOutcome::Canceled)
}

pub async fn delete_v2_workflow_run(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    resource_scope: WorkflowRunResourceScope<'_>,
) -> Result<bool, WorkflowLifecycleError> {
    let mut tx = pool.begin().await?;
    let deleted = delete_run_in_tx(&mut tx, workflow_name, run_id, resource_scope, None).await?;
    tx.commit().await?;
    Ok(deleted)
}

pub async fn delete_claimed_v2_workflow_run(
    pool: &PgPool,
    workflow_name: &str,
    fence: RunWriteFence<'_>,
) -> Result<bool, WorkflowLifecycleError> {
    let mut tx = pool.begin().await?;
    let deleted = delete_run_in_tx(
        &mut tx,
        workflow_name,
        fence.run_id,
        WorkflowRunResourceScope::Unscoped,
        Some(fence),
    )
    .await?;
    tx.commit().await?;
    Ok(deleted)
}

async fn delete_run_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    resource_scope: WorkflowRunResourceScope<'_>,
    fence: Option<RunWriteFence<'_>>,
) -> Result<bool, WorkflowLifecycleError> {
    set_statement_timeout(tx).await?;
    lock_run_ownership_claim(tx, run_id)
        .await
        .map_err(map_database_error)?;
    if let Some(fence) = fence {
        assert_write_fence(tx, run_id, fence, "deleteWorkflowRun").await?;
    }
    let (unscoped, resource_id, project_id) = scope_parts(resource_scope);
    if !run_exists(tx, workflow_name, run_id, unscoped, resource_id, project_id).await? {
        return Ok(false);
    }
    lock_workflow_run(tx, workflow_name, run_id)
        .await
        .map_err(map_database_error)?;
    let row = sqlx::query(
        "SELECT \"stateShared\" FROM public.scarlett_workflow_runs \
         WHERE workflow_name = $1 AND run_id = $2 \
           AND ($3::boolean OR \"resourceId\" IS NOT DISTINCT FROM $4::text) \
           AND ($5::text IS NULL OR project_id = $5::text) FOR UPDATE",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(unscoped)
    .bind(resource_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_database_error)?;
    let Some(row) = row else {
        return Ok(false);
    };
    if fence.is_none() {
        ensure_no_active_owner(tx, workflow_name, run_id).await?;
    }
    let state_shared: bool = row.try_get("stateShared").map_err(map_database_error)?;
    let has_children = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_run_entries e \
         WHERE e.kind = 'state-base' AND e.payload ->> 'workflowName' = $1 \
           AND e.payload ->> 'runId' = $2)",
    )
    .bind(workflow_name)
    .bind(run_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(map_database_error)?;
    if state_shared || has_children {
        return Err(WorkflowLifecycleError::SharedLineage {
            workflow_name: workflow_name.to_owned(),
            run_id: run_id.to_owned(),
        });
    }
    if fence.is_none() {
        invalidate_owner_fence(tx, run_id).await?;
    }
    sqlx::query(
        "DELETE FROM public.scarlett_workflow_run_entries e \
         USING public.scarlett_workflow_runs r \
         WHERE (e.workflow_name, e.run_id) = (r.workflow_name, r.run_id) \
           AND r.workflow_name = $1 AND r.run_id = $2 \
           AND ($3::boolean OR r.\"resourceId\" IS NOT DISTINCT FROM $4::text) \
           AND ($5::text IS NULL OR r.project_id = $5::text)",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(unscoped)
    .bind(resource_id)
    .bind(project_id)
    .execute(&mut **tx)
    .await
    .map_err(map_database_error)?;
    let deleted = sqlx::query(
        "DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2 \
         AND ($3::boolean OR \"resourceId\" IS NOT DISTINCT FROM $4::text) \
         AND ($5::text IS NULL OR project_id = $5::text)",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(unscoped)
    .bind(resource_id)
    .bind(project_id)
    .execute(&mut **tx)
    .await
    .map_err(map_database_error)?
    .rows_affected()
        > 0;
    Ok(deleted)
}

async fn run_exists(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    unscoped: bool,
    resource_id: Option<&str>,
    project_id: Option<&str>,
) -> Result<bool, WorkflowLifecycleError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_runs \
         WHERE workflow_name = $1 AND run_id = $2 \
           AND ($3::boolean OR \"resourceId\" IS NOT DISTINCT FROM $4::text) \
           AND ($5::text IS NULL OR project_id = $5::text))",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(unscoped)
    .bind(resource_id)
    .bind(project_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(map_database_error)
}

async fn ensure_no_active_owner(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<(), WorkflowLifecycleError> {
    let owner = sqlx::query_as::<_, (String, Option<i64>)>(
        "SELECT \"ownerId\", \"leaseExpiresAt\" FROM public.scarlett_workflow_run_owners \
         WHERE \"runId\" = $1 FOR UPDATE",
    )
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_database_error)?;
    let Some((owner_id, Some(expires_at))) = owner else {
        return Ok(());
    };
    let now_ms: i64 =
        sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint")
            .fetch_one(&mut **tx)
            .await
            .map_err(map_database_error)?;
    if expires_at > now_ms {
        return Err(WorkflowLifecycleError::ActiveOwner {
            workflow_name: workflow_name.to_owned(),
            run_id: run_id.to_owned(),
            owner_id,
        });
    }
    Ok(())
}

async fn invalidate_owner_fence(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
) -> Result<(), WorkflowLifecycleError> {
    sqlx::query(
        r#"UPDATE public.scarlett_workflow_run_owners
           SET generation = generation + 1, "leaseExpiresAt" = NULL,
               "updatedAt" = (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint
           WHERE "runId" = $1"#,
    )
    .bind(run_id)
    .execute(&mut **tx)
    .await
    .map_err(map_database_error)?;
    Ok(())
}

async fn set_statement_timeout(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<(), WorkflowLifecycleError> {
    sqlx::query("SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'")
        .execute(&mut **tx)
        .await
        .map_err(map_database_error)?;
    Ok(())
}

fn map_database_error(error: sqlx::Error) -> WorkflowLifecycleError {
    if matches!(&error, sqlx::Error::Database(database) if database.code().as_deref() == Some("57014"))
    {
        WorkflowLifecycleError::Budget
    } else {
        WorkflowLifecycleError::Database(error)
    }
}

fn scope_parts(scope: WorkflowRunResourceScope<'_>) -> (bool, Option<&str>, Option<&str>) {
    match scope {
        WorkflowRunResourceScope::Unscoped => (true, None, None),
        WorkflowRunResourceScope::Exact(resource_id) => (false, resource_id, None),
        WorkflowRunResourceScope::Project {
            project_id,
            resource_id,
        } => (resource_id.is_none(), resource_id, Some(project_id)),
    }
}
