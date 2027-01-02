use sqlx::PgPool;

pub async fn register_worker_key(
    pool: &PgPool,
    project_id: &str,
    worker_id: &str,
    public_key: &[u8],
    registered_at_ms: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO scarlett_worker_identities(project_id,worker_id,public_key,registered_at_ms) \
         VALUES($1,$2,$3,$4)",
    )
    .bind(project_id)
    .bind(worker_id)
    .bind(public_key)
    .bind(registered_at_ms)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn revoke_worker_key(
    pool: &PgPool,
    project_id: &str,
    worker_id: &str,
    revoked_at_ms: i64,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE scarlett_worker_identities SET revoked_at_ms=$3 \
         WHERE project_id=$1 AND worker_id=$2 AND revoked_at_ms IS NULL AND registered_at_ms<=$3",
    )
    .bind(project_id)
    .bind(worker_id)
    .bind(revoked_at_ms)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub async fn active_worker_for_key(
    pool: &PgPool,
    project_id: &str,
    public_key: &[u8],
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT worker_id FROM scarlett_worker_identities \
         WHERE project_id=$1 AND public_key=$2 AND revoked_at_ms IS NULL",
    )
    .bind(project_id)
    .bind(public_key)
    .fetch_optional(pool)
    .await
}
