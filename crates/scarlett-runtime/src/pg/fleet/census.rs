use sqlx::{PgPool, Row};

use super::{
    model::{DEFAULT_LEASE_MS, FleetError, MAX_LEASE_MS, MIN_LEASE_MS, ReservationFence},
    schema,
};

pub async fn renew_worker_lease(
    pool: &PgPool,
    schema_name: &str,
    fence: &ReservationFence,
    provider_run_id: &str,
    not_after_ms: i64,
) -> Result<Option<i64>, FleetError> {
    validate_fence(fence)?;
    validate_identity(provider_run_id)?;
    let reservations = schema::reservations_table(schema_name)?;
    let Some(worker_id) = fence.worker_id.as_deref() else {
        return Ok(None);
    };
    validate_identity(worker_id)?;
    let mut tx = pool.begin().await?;
    schema::lock_fleet_state(&mut tx, schema_name).await?;
    let row = sqlx::query(&format!(
        "SELECT lease_expires_at_ms,started_at_ms FROM {reservations} \
         WHERE reservation_id=$1 AND generation=$2 AND owner_id=$3 AND worker_id=$4 \
           AND work_id=$5 AND repo_id=$6 AND provider_run_id=$7 AND status='running' \
         FOR UPDATE"
    ))
    .bind(&fence.reservation_id)
    .bind(fence.generation)
    .bind(&fence.owner_id)
    .bind(worker_id)
    .bind(&fence.work_id)
    .bind(&fence.repo_id)
    .bind(provider_run_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.commit().await?;
        return Ok(None);
    };

    let now: i64 =
        sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint")
            .fetch_one(&mut *tx)
            .await?;
    let lease_expires_at_ms: i64 = row.try_get("lease_expires_at_ms")?;
    let started_at_ms: Option<i64> = row.try_get("started_at_ms")?;
    let Some(new_expiry) = renewed_expiry(now, lease_expires_at_ms, started_at_ms, not_after_ms)
    else {
        tx.commit().await?;
        return Ok(None);
    };
    let renewed: Option<i64> = sqlx::query_scalar(&format!(
        "UPDATE {reservations} SET lease_expires_at_ms=$8,updated_at_ms=$9 \
         WHERE reservation_id=$1 AND generation=$2 AND owner_id=$3 AND worker_id=$4 \
           AND work_id=$5 AND repo_id=$6 AND provider_run_id=$7 AND status='running' \
           AND lease_expires_at_ms>$9 AND lease_expires_at_ms<=$10 \
         RETURNING lease_expires_at_ms"
    ))
    .bind(&fence.reservation_id)
    .bind(fence.generation)
    .bind(&fence.owner_id)
    .bind(worker_id)
    .bind(&fence.work_id)
    .bind(&fence.repo_id)
    .bind(provider_run_id)
    .bind(new_expiry)
    .bind(now)
    .bind(not_after_ms)
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(renewed)
}

fn renewed_expiry(
    now_ms: i64,
    current_expiry_ms: i64,
    started_at_ms: Option<i64>,
    not_after_ms: i64,
) -> Option<i64> {
    let maximum_expiry_ms = started_at_ms?.checked_add(MAX_LEASE_MS)?;
    let default_expiry_ms = now_ms.checked_add(DEFAULT_LEASE_MS)?;
    if current_expiry_ms <= now_ms
        || current_expiry_ms > not_after_ms
        || not_after_ms <= now_ms
        || not_after_ms > maximum_expiry_ms
    {
        return None;
    }
    Some(current_expiry_ms.max(default_expiry_ms.min(not_after_ms)))
}

/// Record that this exact provider run is still executing.
///
/// A heartbeat is evidence for one reservation generation only; its absence is
/// never evidence that another worker has stopped.
pub async fn observe_provider_running(
    pool: &PgPool,
    schema_name: &str,
    fence: &ReservationFence,
    worker_id: &str,
    provider_run_id: &str,
    ttl_ms: i64,
) -> Result<bool, FleetError> {
    validate_fence(fence)?;
    validate_identity(worker_id)?;
    validate_identity(provider_run_id)?;
    if fence.worker_id.as_deref() != Some(worker_id)
        || !(MIN_LEASE_MS..=MAX_LEASE_MS).contains(&ttl_ms)
    {
        return Err(FleetError::InvalidRequest);
    }

    let reservations = schema::reservations_table(schema_name)?;
    let heartbeats = schema::heartbeat_table(schema_name)?;
    let state = schema::state_table(schema_name)?;
    let mut tx = pool.begin().await?;
    schema::lock_fleet_state(&mut tx, schema_name).await?;

    // INSERT ... SELECT validates the entire generation fence against the
    // currently executing reservation. The state lock serializes this with
    // promote, renew, release and generation replacement.
    let result: Option<i64> = sqlx::query_scalar(&format!(
         "INSERT INTO {heartbeats} AS current(reservation_id,generation,worker_id,owner_id,provider_run_id,heartbeat_at_ms,lease_expires_at_ms) 
         SELECT r.reservation_id,r.generation,r.worker_id,r.owner_id,r.provider_run_id,clock.now_ms,LEAST(clock.now_ms+$7,r.lease_expires_at_ms) 
         FROM {reservations} AS r
         CROSS JOIN LATERAL (SELECT (EXTRACT(EPOCH FROM clock_timestamp())*1000)::bigint AS now_ms) AS clock
         WHERE r.reservation_id=$1 AND r.generation=$2 AND r.owner_id=$3 AND r.work_id=$4 AND r.repo_id=$5
           AND r.worker_id=$6 AND r.provider_run_id=$8 AND r.status='running' AND r.lease_expires_at_ms>clock.now_ms
         ON CONFLICT(reservation_id,generation) DO UPDATE SET
           worker_id=EXCLUDED.worker_id,owner_id=EXCLUDED.owner_id,provider_run_id=EXCLUDED.provider_run_id,
           heartbeat_at_ms=EXCLUDED.heartbeat_at_ms,lease_expires_at_ms=EXCLUDED.lease_expires_at_ms
         WHERE current.worker_id=EXCLUDED.worker_id AND current.owner_id=EXCLUDED.owner_id 
           AND current.provider_run_id=EXCLUDED.provider_run_id 
           AND current.heartbeat_at_ms<=EXCLUDED.heartbeat_at_ms 
         RETURNING heartbeat_at_ms"
    ))
    .bind(&fence.reservation_id)
    .bind(fence.generation)
    .bind(&fence.owner_id)
    .bind(&fence.work_id)
    .bind(&fence.repo_id)
    .bind(worker_id)
    .bind(ttl_ms)
    .bind(provider_run_id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(heartbeat_at_ms) = result {
        sqlx::query(&format!(
            "UPDATE {state} SET heartbeat_observed_at_ms=GREATEST(heartbeat_observed_at_ms,$1) WHERE singleton_id=TRUE"
        ))
        .bind(heartbeat_at_ms)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(result.is_some())
}

fn validate_fence(fence: &ReservationFence) -> Result<(), FleetError> {
    for value in [
        fence.reservation_id.as_str(),
        fence.owner_id.as_str(),
        fence.work_id.as_str(),
        fence.repo_id.as_str(),
    ] {
        validate_identity(value)?;
    }
    if fence.generation < 1 {
        return Err(FleetError::InvalidRequest);
    }
    Ok(())
}

fn validate_identity(value: &str) -> Result<(), FleetError> {
    if value.is_empty()
        || value.len() > 512
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
    {
        return Err(FleetError::InvalidRequest);
    }
    Ok(())
}
