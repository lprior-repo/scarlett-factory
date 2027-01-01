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
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("40P01"))
}

pub(crate) async fn remove_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    force: bool,
) -> Result<Removal, RemovalError> {
    sqlx::query("SELECT run_id FROM flow.step WHERE run_id = $1 FOR UPDATE")
        .bind(run)
        .fetch_all(&mut **tx)
        .await?;
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM flow.run WHERE project_id = $1 AND run_id = $2 FOR UPDATE",
    )
    .bind(project)
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(status) = status else {
        return Ok(Removal::Absent);
    };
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
    Ok(Removal::Removed)
}

pub async fn remove_run(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    force: bool,
) -> Result<Removal, RemovalError> {
    let mut attempt = 0;
    loop {
        let mut tx = pool.begin().await?;
        match remove_in_tx(&mut tx, project, run, force).await {
            Ok(removal) => {
                tx.commit().await?;
                return Ok(removal);
            }
            Err(RemovalError::Database(error)) if is_deadlock(&error) && attempt < 3 => {
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}
