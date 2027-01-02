use sqlx::{PgPool, Postgres, Row, Transaction};

use super::ledger::{db_now, validate_opaque, validate_text};
use super::schema::{self, lock_fleet_state};
use super::{FleetError, ObservedWorker, ReconcileRequest, ReconcileResult, model_tier_name};

pub async fn reconcile(
    pool: &PgPool,
    schema_name: &str,
    request: ReconcileRequest<'_>,
) -> Result<ReconcileResult, FleetError> {
    validate_reconcile_request(&request)?;
    let state = schema::state_table(schema_name)?;
    let observations = schema::observations_table(schema_name)?;
    let observation_runs = schema::observation_runs_table(schema_name)?;
    let mut tx = pool.begin().await?;
    if !prepare_observation_run(&mut tx, schema_name, &state, &observation_runs, &request).await? {
        tx.commit().await?;
        return reconcile_result(&request, false);
    }
    store_observations(&mut tx, &observations, &request).await?;
    prune_observations(&mut tx, &observations, &observation_runs).await?;
    sqlx::query(&format!("UPDATE {state} SET observed_at_ms=$1,observation_id=$2,observation_complete=$3 WHERE singleton_id=TRUE")).bind(request.observed_at_ms).bind(request.observation_id).bind(request.complete).execute(&mut *tx).await?;
    tx.commit().await?;
    reconcile_result(&request, true)
}

fn validate_reconcile_request(request: &ReconcileRequest<'_>) -> Result<(), FleetError> {
    validate_opaque(request.observation_id)?;
    if request.observed_at_ms < 0 || request.workers.len() > 400 {
        return Err(FleetError::InvalidRequest);
    }
    let distinct_workers = request
        .workers
        .iter()
        .map(|worker| worker.worker_id.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    if distinct_workers.len() != request.workers.len() {
        return Err(FleetError::InvalidRequest);
    }
    Ok(())
}

async fn prepare_observation_run(
    tx: &mut Transaction<'_, Postgres>,
    schema_name: &str,
    state: &str,
    observation_runs: &str,
    request: &ReconcileRequest<'_>,
) -> Result<bool, FleetError> {
    lock_fleet_state(tx, schema_name).await?;
    let watermark: i64 = sqlx::query_scalar(&format!(
        "SELECT observed_at_ms FROM {state} WHERE singleton_id=TRUE"
    ))
    .fetch_one(&mut **tx)
    .await?;
    let now = db_now(tx).await?;
    if request.observed_at_ms > now {
        return Err(FleetError::InvalidRequest);
    }
    if request.observed_at_ms <= watermark {
        return Ok(false);
    }
    sqlx::query(&format!("INSERT INTO {observation_runs}(observation_id,observed_at_ms,complete) VALUES($1,$2,$3) ON CONFLICT(observation_id) DO NOTHING"))
        .bind(request.observation_id).bind(request.observed_at_ms).bind(request.complete).execute(&mut **tx).await?;
    let run = sqlx::query(&format!(
        "SELECT observed_at_ms,complete FROM {observation_runs} WHERE observation_id=$1 FOR UPDATE"
    ))
    .bind(request.observation_id)
    .fetch_one(&mut **tx)
    .await?;
    let recorded_at: i64 = run.try_get("observed_at_ms")?;
    let recorded_complete: bool = run.try_get("complete")?;
    if recorded_at != request.observed_at_ms || recorded_complete != request.complete {
        return Err(FleetError::InvalidRequest);
    }
    Ok(true)
}

async fn store_observations(
    tx: &mut Transaction<'_, Postgres>,
    observations: &str,
    request: &ReconcileRequest<'_>,
) -> Result<(), FleetError> {
    for worker in request.workers {
        record_observation(tx, observations, request, worker).await?;
    }
    let stored_workers: i64 = sqlx::query_scalar(&format!(
        "SELECT COUNT(*) FROM {observations} WHERE observation_id=$1"
    ))
    .bind(request.observation_id)
    .fetch_one(&mut **tx)
    .await?;
    if usize::try_from(stored_workers).map_err(|_| FleetError::InvalidState)?
        != request.workers.len()
    {
        return Err(FleetError::InvalidRequest);
    }
    Ok(())
}

async fn prune_observations(
    tx: &mut Transaction<'_, Postgres>,
    observations: &str,
    observation_runs: &str,
) -> Result<(), FleetError> {
    sqlx::query(&format!("DELETE FROM {observations} WHERE observation_id IN (SELECT observation_id FROM {observation_runs} ORDER BY observed_at_ms DESC,observation_id OFFSET 400)"))
        .execute(&mut **tx).await?;
    sqlx::query(&format!("DELETE FROM {observation_runs} WHERE observation_id IN (SELECT observation_id FROM {observation_runs} ORDER BY observed_at_ms DESC,observation_id OFFSET 400)"))
        .execute(&mut **tx).await?;
    Ok(())
}

fn reconcile_result(
    request: &ReconcileRequest<'_>,
    accepted: bool,
) -> Result<ReconcileResult, FleetError> {
    Ok(ReconcileResult {
        accepted,
        workers_seen: u16::try_from(request.workers.len())
            .map_err(|_| FleetError::InvalidRequest)?,
        stale: !accepted,
    })
}

async fn record_observation(
    tx: &mut Transaction<'_, Postgres>,
    observations: &str,
    request: &ReconcileRequest<'_>,
    worker: &ObservedWorker,
) -> Result<(), FleetError> {
    validate_opaque(&worker.worker_id)?;
    validate_opaque(&worker.owner_id)?;
    validate_opaque(&worker.repo_id)?;
    validate_text(&worker.role, 128)?;
    if let Some(provider_run_id) = &worker.provider_run_id {
        validate_opaque(provider_run_id)?;
    }
    if let Some(work_id) = &worker.work_id {
        validate_opaque(work_id)?;
    }
    let recorded = sqlx::query(&format!("INSERT INTO {observations} AS existing(observation_id,observed_at_ms,complete,worker_id,provider_run_id,work_id,owner_id,repo_id,role,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes,resource_disk_bytes) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13::text::numeric,$14::text::numeric) ON CONFLICT(observation_id,worker_id) DO UPDATE SET worker_id=EXCLUDED.worker_id WHERE existing.observed_at_ms=EXCLUDED.observed_at_ms AND existing.complete=EXCLUDED.complete AND existing.provider_run_id IS NOT DISTINCT FROM EXCLUDED.provider_run_id AND existing.work_id IS NOT DISTINCT FROM EXCLUDED.work_id AND existing.owner_id=EXCLUDED.owner_id AND existing.repo_id=EXCLUDED.repo_id AND existing.role=EXCLUDED.role AND existing.model_tier=EXCLUDED.model_tier AND existing.resource_builds=EXCLUDED.resource_builds AND existing.resource_gpu_slots=EXCLUDED.resource_gpu_slots AND existing.resource_memory_bytes=EXCLUDED.resource_memory_bytes AND existing.resource_disk_bytes=EXCLUDED.resource_disk_bytes"))
        .bind(request.observation_id).bind(request.observed_at_ms).bind(request.complete).bind(&worker.worker_id).bind(&worker.provider_run_id).bind(&worker.work_id).bind(&worker.owner_id).bind(&worker.repo_id).bind(&worker.role).bind(model_tier_name(worker.model_tier)).bind(i32::from(worker.resources.builds)).bind(i32::from(worker.resources.gpu_slots)).bind(worker.resources.memory_bytes.to_string()).bind(worker.resources.disk_bytes.to_string()).execute(&mut **tx).await?;
    if recorded.rows_affected() != 1 {
        return Err(FleetError::InvalidRequest);
    }
    Ok(())
}
