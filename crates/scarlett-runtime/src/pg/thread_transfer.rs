use sqlx::{PgPool, Row};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ThreadTransferError {
    #[error("Thread \"{0}\" not found")]
    NotFound(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadTransfer {
    Unchanged,
    Moved,
}

pub async fn update_thread_resource_id(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<ThreadTransfer, ThreadTransferError> {
    let mut tx = pool.begin().await?;
    let current: Option<String> =
        sqlx::query(r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1 FOR UPDATE"#)
            .bind(thread_id)
            .fetch_optional(&mut *tx)
            .await?
            .map(|row| row.try_get("resourceId"))
            .transpose()?;
    let Some(current) = current else {
        return Err(ThreadTransferError::NotFound(thread_id.to_owned()));
    };
    if current == resource_id {
        tx.commit().await?;
        return Ok(ThreadTransfer::Unchanged);
    }
    sqlx::query(
        r#"UPDATE scarlett_threads SET "resourceId" = $1, "updatedAt" = NOW(), "updatedAtZ" = NOW() WHERE id = $2"#,
    )
    .bind(resource_id)
    .bind(thread_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(r#"UPDATE scarlett_messages SET "resourceId" = $1 WHERE thread_id = $2"#)
        .bind(resource_id)
        .bind(thread_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ThreadTransfer::Moved)
}
