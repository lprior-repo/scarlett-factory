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

pub(crate) fn is_deadlock(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db)
        if matches!(db.code().as_deref(), Some("40P01") | Some("40001")))
}

pub(crate) async fn remove_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    force: bool,
) -> Result<Removal, RemovalError> {
    let Some(status) = lock_run(tx, project, run).await? else {
        return Ok(Removal::Absent);
    };
    remove_locked(tx, project, run, &status, force).await?;
    Ok(Removal::Removed)
}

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
        sqlx::query("SELECT s.run_id FROM flow.step s JOIN flow.run r ON r.run_id = s.run_id WHERE r.project_id = $1 AND r.run_id = $2 FOR UPDATE OF s")
            .bind(project)
            .bind(run)
            .fetch_all(&mut **tx)
            .await?;
    }
    Ok(status)
}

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
    if matches!(status, "running" | "waiting-budget") {
        if !force {
            return Err(RemovalError::Active);
        }
        let cancelled = sqlx::query(
            "UPDATE flow.run SET status = 'cancelled', finished_at = clock_timestamp()
             WHERE project_id = $1 AND run_id = $2 AND status IN ('running','waiting-budget')",
        )
        .bind(project)
        .bind(run)
        .execute(&mut **tx)
        .await?
        .rows_affected()
            == 1;
        if !cancelled {
            return Err(RemovalError::Contended);
        }
        if !reserve_batch(tx, &[run], &[0], &[run]).await? {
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
    for _ in 0..3 {
        match remove_once(pool, project, run, force).await? {
            Err(RemovalError::Database(error)) if is_deadlock(&error) => {}
            result => return result,
        }
    }
    remove_once(pool, project, run, force).await?
}

async fn remove_once(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    force: bool,
) -> Result<Result<Removal, RemovalError>, RemovalError> {
    let mut tx = pool.begin().await?;
    match remove_in_tx(&mut tx, project, run, force).await {
        Ok(removal) => {
            tx.commit().await?;
            Ok(Ok(removal))
        }
        Err(error) => Ok(Err(error)),
    }
}
