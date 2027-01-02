use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Debug, sqlx::FromRow)]
pub struct Enrollment {
    pub enrollment_id: Uuid,
    pub worker_id: String,
}

pub async fn register_worker_key(
    pool: &PgPool,
    project_id: &str,
    worker_id: &str,
    public_key: &[u8],
    registered_at_ms: i64,
) -> Result<Uuid, sqlx::Error> {
    let mut tx = super::factory_dispatch_leases::begin_claim_transaction(pool).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 188247617))")
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
    let version = sqlx::query_scalar(
        "INSERT INTO public.scarlett_worker_identities
         (project_id,worker_id,public_key,registered_at_ms)
         SELECT $1,$2,$3,$4 WHERE NOT EXISTS (
             SELECT 1 FROM public.scarlett_worker_identities WHERE project_id=$1 AND public_key=$3
         ) RETURNING enrollment_id",
    )
    .bind(project_id)
    .bind(worker_id)
    .bind(public_key)
    .bind(registered_at_ms)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| sqlx::Error::Protocol("Verifier key has already been enrolled for this project".into()))?;
    tx.commit().await?;
    Ok(version)
}

pub async fn revoke_worker_key(
    pool: &PgPool,
    project_id: &str,
    worker_id: &str,
    revoked_at_ms: i64,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE public.scarlett_worker_identities SET revoked_at_ms=$3 \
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
) -> Result<Option<Enrollment>, sqlx::Error> {
    sqlx::query_as(
        "SELECT enrollment_id, worker_id FROM public.scarlett_worker_identities \
         WHERE project_id=$1 AND public_key=$2 AND revoked_at_ms IS NULL",
    )
    .bind(project_id)
    .bind(public_key)
    .fetch_optional(pool)
    .await
}

pub async fn lock_for_delivery(
    pool: &PgPool,
    project_id: &str,
    enrollment: Option<Uuid>,
) -> Result<Option<Transaction<'static, Postgres>>, sqlx::Error> {
    let Some(enrollment) = enrollment else {
        return Ok(None);
    };
    let mut tx = super::factory_dispatch_leases::begin_claim_transaction(pool).await?;
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout = '240s'")
        .execute(&mut *tx)
        .await?;
    if lock_active_enrollment(&mut tx, project_id, enrollment).await? {
        Ok(Some(tx))
    } else {
        tx.rollback().await?;
        Ok(None)
    }
}

pub async fn lock_active_enrollment(
    tx: &mut Transaction<'_, Postgres>,
    project_id: &str,
    enrollment: Uuid,
) -> Result<bool, sqlx::Error> {
    let active: Option<Uuid> = sqlx::query_scalar(
        "SELECT enrollment_id FROM public.scarlett_worker_identities
         WHERE project_id=$1 AND enrollment_id=$2 AND revoked_at_ms IS NULL FOR SHARE",
    )
    .bind(project_id)
    .bind(enrollment)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(active.is_some())
}
