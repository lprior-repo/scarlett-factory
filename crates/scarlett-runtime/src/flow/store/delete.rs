use sqlx::{PgPool, Postgres, Transaction};
use thiserror::Error;
use uuid::Uuid;

use super::budget::reserve_batch;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Removal {
    Absent,
    Removed,
}

#[derive(Debug, Error)]
pub enum RemovalError {
    #[error("run has engine children")]
    HasChildren,
    #[error("run is still running")]
    Active,
    #[error("run has an active scope or sandbox reference")]
    Releasing,
    #[error("run budget could not be settled")]
    Budget,
    #[error("run is contended by a worker")]
    Contended,
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

/// Locks a native run for removal and returns its status, or `None` when the project has no such
/// run.
///
/// Lock order for every removal path, including `api_runs::manage::delete`: `flow.run` first,
/// then `flow.step`, then dependent metadata such as `public.scarlett_api_runs`. This is also the
/// order the engine's answer, resume and restart paths already use, so a removal cannot deadlock
/// with an owner tick. No path may take a step lock before the run lock.
pub(crate) async fn lock_run(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM flow.run WHERE project_id = $1 AND run_id = $2 FOR UPDATE",
    )
    .bind(project)
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?;
    if status.is_some() {
        sqlx::query("SELECT run_id FROM flow.step WHERE run_id = $1 FOR UPDATE")
            .bind(run)
            .fetch_all(&mut **tx)
            .await?;
    }
    Ok(status)
}

/// Removes a run whose row and steps are already locked by `lock_run` in this transaction.
pub(crate) async fn remove_locked(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    status: &str,
    force: bool,
) -> Result<(), RemovalError> {
    let children: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM flow.run WHERE parent_run = $1)")
            .bind(run)
            .fetch_one(&mut **tx)
            .await?;
    if children {
        return Err(RemovalError::HasChildren);
    }
    let scope_active: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.scope WHERE run_id = $1 AND (state IN ('acquiring', 'held', 'releasing') OR sandbox_ref IS NOT NULL))",
    )
    .bind(run)
    .fetch_one(&mut **tx)
    .await?;
    if scope_active {
        if force {
            return Err(RemovalError::Releasing);
        }
        return Err(RemovalError::Active);
    }
    if status == "running" && !force {
        return Err(RemovalError::Active);
    }
    let has_reservations: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.record WHERE run_id = $1 AND reserved_microusd > 0)",
    )
    .bind(run)
    .fetch_one(&mut **tx)
    .await?;
    if has_reservations {
        let granted = reserve_batch(tx, &[run], &[0], &[run]).await?;
        if !granted {
            return Err(RemovalError::Budget);
        }
    }
    sqlx::query("DELETE FROM flow.run WHERE project_id = $1 AND run_id = $2")
        .bind(project)
        .bind(run)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub async fn remove_run(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    force: bool,
) -> Result<Removal, RemovalError> {
    let mut tx = pool.begin().await?;
    let Some(status) = lock_run(&mut tx, project, run).await? else {
        return Ok(Removal::Absent);
    };
    remove_locked(&mut tx, project, run, &status, force).await?;
    tx.commit().await?;
    Ok(Removal::Removed)
}
