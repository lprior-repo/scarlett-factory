use sqlx::PgPool;

use super::{model::{FleetError, ReservationFence, MAX_LEASE_MS, MIN_LEASE_MS}, schema};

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
