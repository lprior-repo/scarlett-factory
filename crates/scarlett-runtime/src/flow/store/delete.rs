use sqlx::{Postgres, Transaction};
use thiserror::Error;
use uuid::Uuid;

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
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

pub async fn remove_run(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    force: bool,
) -> Result<Removal, RemovalError> {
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
    if status == "running" && !force {
        return Err(RemovalError::Active);
    }
    sqlx::query("DELETE FROM flow.run WHERE project_id = $1 AND run_id = $2")
        .bind(project)
        .bind(run)
        .execute(&mut **tx)
        .await?;
    Ok(Removal::Removed)
}
