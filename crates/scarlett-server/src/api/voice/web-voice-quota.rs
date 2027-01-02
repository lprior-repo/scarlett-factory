#![forbid(unsafe_code)]

use std::time::Duration;

use sqlx::PgPool;

use super::{Scope, VOICE_REQUESTS_PER_MINUTE, rate_key};

pub(in crate::units) struct PersistentRateReservation {
    pool: PgPool,
    pending: Option<PendingVoiceSlot>,
}

struct PendingVoiceSlot {
    org_id: String,
    user_id: String,
    slot: i16,
    id: String,
}

const VOICE_RESERVATION_LEASE: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub(in crate::units) enum PersistentReserveError {
    Limited(u64),
    Storage,
}

impl PendingVoiceSlot {
    async fn finish(&self, pool: &PgPool, commit: bool) -> Result<(), sqlx::Error> {
        let mut transaction = pool.begin().await?;
        let updated = sqlx::query(
            "UPDATE voice_live_mint_quota_slots
             SET committed_at = CASE WHEN $5 THEN clock_timestamp() ELSE committed_at END,
                 reservation_id = NULL, reserved_until = NULL
             WHERE org_id = $1 AND user_id = $2 AND slot = $3 AND reservation_id = $4::text::uuid
               AND (NOT $5 OR reserved_until > clock_timestamp())",
        )
        .bind(&self.org_id)
        .bind(&self.user_id)
        .bind(self.slot)
        .bind(&self.id)
        .bind(commit)
        .execute(&mut *transaction)
        .await?;
        if commit && updated.rows_affected() != 1 {
            return Err(sqlx::Error::RowNotFound);
        }
        if commit {
            sqlx::query(
                "INSERT INTO voice_live_mint_quota (org_id, user_id, committed_at)
                 VALUES ($1, $2, clock_timestamp())",
            )
            .bind(&self.org_id)
            .bind(&self.user_id)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await
    }
}

impl PersistentRateReservation {
    async fn finish(&mut self, commit: bool) -> Result<(), sqlx::Error> {
        let pending = self.pending.as_ref().ok_or(sqlx::Error::RowNotFound)?;
        pending.finish(&self.pool, commit).await?;
        self.pending = None;
        Ok(())
    }

    pub(in crate::units) async fn commit(&mut self) -> Result<(), sqlx::Error> {
        self.finish(true).await
    }

    pub(in crate::units) async fn release(&mut self) -> Result<(), sqlx::Error> {
        self.finish(false).await
    }
}

impl Drop for PersistentRateReservation {
    fn drop(&mut self) {
        if let Some(pending) = self.pending.take() {
            let pool = self.pool.clone();
            scarlett_runtime::background::spawn(async move {
                if let Err(error) = pending.finish(&pool, false).await {
                    tracing::warn!(%error, "voice quota reservation cleanup failed");
                }
            });
        }
    }
}

pub(in crate::units) async fn reserve_persistent_rate_limit(
    pool: &PgPool,
    scope: &Scope,
) -> Result<PersistentRateReservation, PersistentReserveError> {
    let lock_key = rate_key(scope);
    let mut transaction = pool
        .begin()
        .await
        .map_err(|_| PersistentReserveError::Storage)?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(&lock_key)
        .execute(&mut *transaction)
        .await
        .map_err(|_| PersistentReserveError::Storage)?;
    let slot_count = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM voice_live_mint_quota_slots WHERE org_id = $1 AND user_id = $2",
    )
    .bind(&scope.org_id)
    .bind(&scope.user_id)
    .fetch_one(&mut *transaction)
    .await
    .map_err(|_| PersistentReserveError::Storage)?;
    if slot_count == 0 {
        sqlx::query(
            "WITH recent AS (
                SELECT (ROW_NUMBER() OVER (ORDER BY committed_at DESC) - 1)::smallint AS slot, committed_at
                FROM voice_live_mint_quota
                WHERE org_id = $1 AND user_id = $2 AND committed_at > clock_timestamp() - INTERVAL '60 seconds'
                ORDER BY committed_at DESC LIMIT $3::integer
             ), slots AS (SELECT generate_series(0, $3::integer - 1)::smallint AS slot)
             INSERT INTO voice_live_mint_quota_slots (org_id, user_id, slot, committed_at)
             SELECT $1, $2, slots.slot, recent.committed_at FROM slots LEFT JOIN recent USING (slot)",
        )
        .bind(&scope.org_id)
        .bind(&scope.user_id)
        .bind(i32::try_from(VOICE_REQUESTS_PER_MINUTE).map_err(|_| PersistentReserveError::Storage)?)
        .execute(&mut *transaction)
        .await
        .map_err(|_| PersistentReserveError::Storage)?;
    }
    let reservation = claim_voice_slot(&mut transaction, pool, scope).await?;
    transaction
        .commit()
        .await
        .map_err(|_| PersistentReserveError::Storage)?;
    Ok(reservation)
}

async fn claim_voice_slot(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    pool: &PgPool,
    scope: &Scope,
) -> Result<PersistentRateReservation, PersistentReserveError> {
    let id = uuid::Uuid::new_v4().to_string();
    let slot = sqlx::query_scalar::<_, i16>(
        "WITH available AS (
            SELECT slot FROM voice_live_mint_quota_slots
            WHERE org_id = $1 AND user_id = $2
              AND (committed_at IS NULL OR committed_at <= clock_timestamp() - INTERVAL '60 seconds')
              AND (reserved_until IS NULL OR reserved_until <= clock_timestamp())
            ORDER BY slot LIMIT 1 FOR UPDATE
         )
         UPDATE voice_live_mint_quota_slots AS quota
         SET reservation_id = $3::text::uuid, reserved_until = clock_timestamp() + make_interval(secs => $4)
         FROM available
         WHERE quota.org_id = $1 AND quota.user_id = $2 AND quota.slot = available.slot
         RETURNING quota.slot",
    )
    .bind(&scope.org_id)
    .bind(&scope.user_id)
    .bind(&id)
    .bind(VOICE_RESERVATION_LEASE.as_secs_f64())
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| PersistentReserveError::Storage)?;
    let Some(slot) = slot else {
        let retry_after = voice_slot_retry_after(transaction, scope).await?;
        return Err(PersistentReserveError::Limited(retry_after));
    };
    Ok(PersistentRateReservation {
        pool: pool.clone(),
        pending: Some(PendingVoiceSlot {
            org_id: scope.org_id.clone(),
            user_id: scope.user_id.clone(),
            slot,
            id,
        }),
    })
}

async fn voice_slot_retry_after(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &Scope,
) -> Result<u64, PersistentReserveError> {
    let seconds = sqlx::query_scalar::<_, i64>(
        "SELECT GREATEST(1, CEIL(EXTRACT(EPOCH FROM
             MIN(GREATEST(committed_at + INTERVAL '60 seconds', reserved_until)) - clock_timestamp()
         )))::bigint
         FROM voice_live_mint_quota_slots WHERE org_id = $1 AND user_id = $2",
    )
    .bind(&scope.org_id)
    .bind(&scope.user_id)
    .fetch_one(&mut **transaction)
    .await
    .map_err(|_| PersistentReserveError::Storage)?;
    u64::try_from(seconds).map_err(|_| PersistentReserveError::Storage)
}
