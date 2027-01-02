use scarlett_core::fleet::{
    BlockReason, DecisionResult, FleetPlan, FleetPolicy, FleetSnapshot, ModelTier, OwnerId, RepoId,
    ReservationRecord, ResourceBudget, ResourceCharge, Role, Timestamp, WorkId, WorkItem,
    WorkerRecord,
};
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgRow};

use super::queue;
use super::schema::{self, lock_fleet_state};
use super::{
    FleetError, FleetReceipt, FleetReservation, MAX_LEASE_MS, MIN_LEASE_MS, ObservedWorker,
    PromotionOutcome, ReconcileRequest, ReconcileResult, ReservationFence, ReservationState,
    ReserveOutcome, ReserveRequest, TerminalOutcome, model_tier_name, parse_model_tier,
};
use crate::fleet_metrics::{FleetMetricEvent, FleetMetricKind, record_event_in_tx};

const MAX_QUEUE: i64 = 256;
const MAX_RECOVERY_BATCH: u16 = 10_000;

pub async fn reserve(
    pool: &PgPool,
    schema_name: &str,
    request: ReserveRequest<'_>,
) -> Result<ReserveOutcome, FleetError> {
    reserve_with_lane(pool, schema_name, request, None).await
}

pub async fn reserve_with_lane(
    pool: &PgPool,
    schema_name: &str,
    request: ReserveRequest<'_>,
    lane: Option<super::LaneAdmission<'_>>,
) -> Result<ReserveOutcome, FleetError> {
    validate_reserve_request(&request)?;
    let state = schema::state_table(schema_name)?;
    let reservations = schema::reservations_table(schema_name)?;
    let waiting = schema::waiting_table(schema_name)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let now = db_now(&mut tx).await?;
    let state_row = sqlx::query(&format!("SELECT global_cap, sol_low_auto_ratio, budget_builds, budget_gpu_slots, budget_memory_bytes::text AS memory_bytes, budget_disk_bytes::text AS disk_bytes, intake_paused, repo_cursor, role_cursor FROM {state} WHERE singleton_id=TRUE"))
        .fetch_one(&mut *tx).await?;
    expire_for_reserve(&mut tx, schema_name, &reservations, &request, now).await?;
    if let Some(outcome) =
        existing_reservation_outcome(&mut tx, &reservations, &waiting, &request, now).await?
    {
        tx.commit().await?;
        return Ok(outcome);
    }
    if let Some(outcome) = duplicate_outcome(&mut tx, &reservations, &waiting, &request).await? {
        tx.commit().await?;
        return Ok(outcome);
    }
    let generation = next_generation(&mut tx, &reservations, request.reservation_id).await?;
    let pause: bool = state_row.try_get("intake_paused")?;
    let first_seen = match prepare_waiter(&mut tx, &waiting, &request, now).await? {
        WaiterPreparation::Ready(first_seen) => first_seen,
        WaiterPreparation::Rejected(reason) => {
            tx.commit().await?;
            return Ok(ReserveOutcome::Rejected(reason));
        }
    };
    upsert_waiter(&mut tx, &waiting, &request, first_seen, now).await?;
    if pause {
        let pos = queue::position(&mut tx, &waiting, request.work_id, now).await?;
        tx.commit().await?;
        return Ok(ReserveOutcome::Waiting(pos));
    }
    let outcome = apply_plan(
        &mut tx,
        schema_name,
        &reservations,
        &waiting,
        &state_row,
        &request,
        generation,
        now,
    )
    .await?;
    if matches!(outcome, ReserveOutcome::Granted(_)) {
        if let Some(lane) = lane && !super::lane_admission::reserve(&mut tx, lane.org_id, request.project_id, request.work_id, lane.tier, request.reservation_id).await? {
            sqlx::query(&format!("DELETE FROM {reservations} WHERE reservation_id=$1 AND generation=$2 AND status='reserved'"))
                .bind(request.reservation_id).bind(generation).execute(&mut *tx).await?;
            upsert_waiter(&mut tx, &waiting, &request, first_seen, now).await?;
            tx.commit().await?;
            return Ok(ReserveOutcome::Rejected(BlockReason::Capacity));
        }
    }
    record_admission(&mut tx, schema_name, &request, &outcome, now).await?;
    tx.commit().await?;
    Ok(outcome)
}

enum WaiterPreparation {
    Ready(i64),
    Rejected(BlockReason),
}

async fn expire_for_reserve(
    tx: &mut Transaction<'_, Postgres>,
    schema_name: &str,
    reservations: &str,
    request: &ReserveRequest<'_>,
    now: i64,
) -> Result<(), FleetError> {
    expire_one_id(tx, schema_name, reservations, request.reservation_id, now).await?;
    expire_matching_stale(
        tx,
        schema_name,
        reservations,
        request.work_id,
        request.owner_id,
        now,
    )
    .await
}

async fn prepare_waiter(
    tx: &mut Transaction<'_, Postgres>,
    waiting: &str,
    request: &ReserveRequest<'_>,
    now: i64,
) -> Result<WaiterPreparation, FleetError> {
    sqlx::query(&format!("DELETE FROM {waiting} WHERE expires_at_ms <= $1"))
        .bind(now)
        .execute(&mut **tx)
        .await?;
    let existing = sqlx::query(&format!("SELECT first_seen_ms,project_id,owner_id,repo_id,reservation_id,role,provider,model,effort,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes::text AS memory_bytes,resource_disk_bytes::text AS disk_bytes FROM {waiting} WHERE work_id=$1 FOR UPDATE"))
        .bind(request.work_id).fetch_optional(&mut **tx).await?;
    let existing_waiter = existing.is_some();
    let first_seen = match existing {
        Some(row) => {
            if !same_waiter(&row, request)? {
                return Ok(WaiterPreparation::Rejected(BlockReason::DuplicateWork));
            }
            row.try_get("first_seen_ms")?
        }
        None => now,
    };
    let waiting_count: i64 =
        sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {waiting} WHERE work_id<>$1"))
            .bind(request.work_id)
            .fetch_one(&mut **tx)
            .await?;
    if !existing_waiter && waiting_count >= MAX_QUEUE {
        return Ok(WaiterPreparation::Rejected(BlockReason::Capacity));
    }
    Ok(WaiterPreparation::Ready(first_seen))
}

fn same_waiter(row: &PgRow, request: &ReserveRequest<'_>) -> Result<bool, FleetError> {
    Ok(row.try_get::<Option<String>, _>("project_id")?.as_deref() == Some(request.project_id)
        && row.try_get::<String, _>("owner_id")? == request.owner_id
        && row.try_get::<String, _>("repo_id")? == request.repo_id
        && row.try_get::<String, _>("reservation_id")? == request.reservation_id
        && row.try_get::<String, _>("role")? == request.role
        && row.try_get::<String, _>("provider")? == request.provider
        && row.try_get::<String, _>("model")? == request.model
        && row.try_get::<Option<String>, _>("effort")?.as_deref() == request.effort
        && row.try_get::<String, _>("model_tier")? == model_tier_name(request.model_tier)
        && row.try_get::<i32, _>("resource_builds")? == i32::from(request.resources.builds)
        && row.try_get::<i32, _>("resource_gpu_slots")? == i32::from(request.resources.gpu_slots)
        && row
            .try_get::<String, _>("memory_bytes")?
            .parse::<u64>()
            .map_err(|_| FleetError::InvalidState)?
            == request.resources.memory_bytes
        && row
            .try_get::<String, _>("disk_bytes")?
            .parse::<u64>()
            .map_err(|_| FleetError::InvalidState)?
            == request.resources.disk_bytes)
}

async fn upsert_waiter(
    tx: &mut Transaction<'_, Postgres>,
    waiting: &str,
    request: &ReserveRequest<'_>,
    first_seen: i64,
    now: i64,
) -> Result<(), FleetError> {
    sqlx::query(&format!("INSERT INTO {waiting}(work_id,reservation_id,owner_id,repo_id,role,provider,model,effort,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes,resource_disk_bytes,reserved_slots,first_seen_ms,last_seen_ms,expires_at_ms,work_state) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::text::numeric,$13::text::numeric,1,$14,$15,$16,'ready') ON CONFLICT(work_id) DO UPDATE SET reservation_id=EXCLUDED.reservation_id,owner_id=EXCLUDED.owner_id,repo_id=EXCLUDED.repo_id,role=EXCLUDED.role,provider=EXCLUDED.provider,model=EXCLUDED.model,effort=EXCLUDED.effort,model_tier=EXCLUDED.model_tier,resource_builds=EXCLUDED.resource_builds,resource_gpu_slots=EXCLUDED.resource_gpu_slots,resource_memory_bytes=EXCLUDED.resource_memory_bytes,resource_disk_bytes=EXCLUDED.resource_disk_bytes,last_seen_ms=EXCLUDED.last_seen_ms,expires_at_ms=EXCLUDED.expires_at_ms,work_state='ready'"))
        .bind(request.work_id).bind(request.reservation_id).bind(request.owner_id).bind(request.repo_id).bind(request.role)
        .bind(request.provider).bind(request.model).bind(request.effort).bind(model_tier_name(request.model_tier))
        .bind(i32::from(request.resources.builds)).bind(i32::from(request.resources.gpu_slots))
        .bind(request.resources.memory_bytes.to_string())
        .bind(request.resources.disk_bytes.to_string())
        .bind(first_seen).bind(now).bind(now.checked_add(request.lease_ms).ok_or(FleetError::InvalidLease)?)
        .execute(&mut **tx).await?;
    sqlx::query(&format!("UPDATE {waiting} SET project_id=$1 WHERE work_id=$2"))
        .bind(request.project_id).bind(request.work_id).execute(&mut **tx).await?;
    Ok(())
}

async fn apply_plan(
    tx: &mut Transaction<'_, Postgres>,
    schema_name: &str,
    reservations: &str,
    waiting: &str,
    state_row: &PgRow,
    request: &ReserveRequest<'_>,
    generation: i64,
    now: i64,
) -> Result<ReserveOutcome, FleetError> {
    let policy = policy_from_state(state_row)?;
    let mut snapshot = active_snapshot(tx, reservations, state_row, now).await?;
    snapshot.backlog = queue::backlog(tx, waiting, now, request.work_id).await?;
    let plan = FleetPlan::build(&snapshot, &policy)?;
    let selected = plan
        .decisions
        .iter()
        .find(|decision| decision.work_id.as_str() == request.work_id)
        .map(|decision| decision.result.clone());
    match selected {
        Some(DecisionResult::Selected) => {
            let expires = now
                .checked_add(request.lease_ms)
                .ok_or(FleetError::InvalidLease)?;
            sqlx::query(&format!("INSERT INTO {reservations}(reservation_id,generation,work_id,owner_id,repo_id,role,provider,model,effort,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes,resource_disk_bytes,reserved_slots,status,lease_expires_at_ms,created_at_ms,updated_at_ms) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13::text::numeric,$14::text::numeric,1,'reserved',$15,$16,$16) ON CONFLICT(reservation_id) DO UPDATE SET generation=EXCLUDED.generation,work_id=EXCLUDED.work_id,owner_id=EXCLUDED.owner_id,repo_id=EXCLUDED.repo_id,role=EXCLUDED.role,provider=EXCLUDED.provider,model=EXCLUDED.model,effort=EXCLUDED.effort,model_tier=EXCLUDED.model_tier,resource_builds=EXCLUDED.resource_builds,resource_gpu_slots=EXCLUDED.resource_gpu_slots,resource_memory_bytes=EXCLUDED.resource_memory_bytes,resource_disk_bytes=EXCLUDED.resource_disk_bytes,reserved_slots=1,status='reserved',lease_expires_at_ms=EXCLUDED.lease_expires_at_ms,created_at_ms=EXCLUDED.created_at_ms,updated_at_ms=EXCLUDED.updated_at_ms,started_at_ms=NULL,ended_at_ms=NULL,worker_id=NULL,provider_run_id=NULL,outcome=NULL,released_by=NULL,release_reason=NULL"))
                .bind(request.reservation_id).bind(generation).bind(request.work_id).bind(request.owner_id).bind(request.repo_id).bind(request.role)
                .bind(request.provider).bind(request.model).bind(request.effort).bind(model_tier_name(request.model_tier))
                .bind(i32::from(request.resources.builds)).bind(i32::from(request.resources.gpu_slots))
                .bind(request.resources.memory_bytes.to_string())
                .bind(request.resources.disk_bytes.to_string())
                .bind(expires).bind(now).execute(&mut **tx).await?;
            sqlx::query(&format!("UPDATE {reservations} SET project_id=$1 WHERE reservation_id=$2"))
                .bind(request.project_id).bind(request.reservation_id).execute(&mut **tx).await?;
            sqlx::query(&format!("DELETE FROM {waiting} WHERE work_id=$1"))
                .bind(request.work_id)
                .execute(&mut **tx)
                .await?;
            persist_cursors(tx, schema_name, &plan, now).await?;
            let reservation = get_reservation_tx(tx, reservations, request.reservation_id)
                .await?
                .ok_or(FleetError::InvalidState)?;
            Ok(outcome_from_reservation(reservation))
        }
        Some(DecisionResult::Blocked(reason)) => {
            sqlx::query(&format!("DELETE FROM {waiting} WHERE work_id=$1"))
                .bind(request.work_id)
                .execute(&mut **tx)
                .await?;
            Ok(ReserveOutcome::Rejected(reason))
        }
        None => Ok(ReserveOutcome::Waiting(
            queue::position(tx, waiting, request.work_id, now).await?,
        )),
    }
}

async fn record_admission(
    tx: &mut Transaction<'_, Postgres>,
    schema_name: &str,
    request: &ReserveRequest<'_>,
    outcome: &ReserveOutcome,
    now: i64,
) -> Result<(), FleetError> {
    if let ReserveOutcome::Granted(reservation) = outcome {
        let event = FleetMetricEvent {
            event_id: metric_event_id(&reservation.fence, "admitted"),
            reservation_id: reservation.fence.reservation_id.clone(),
            generation: reservation.fence.generation,
            kind: FleetMetricKind::AdmissionStarted,
            occurred_at_ms: now,
            model_tier: reservation.model_tier,
            owner_id: reservation.fence.owner_id.clone(),
            worker_id: None,
            outcome: None,
        };
        record_event_in_tx(tx, schema_name, &event).await?;
        persist_request_cursor(tx, schema_name, request.repo_id, request.role).await?;
    }
    Ok(())
}

async fn existing_reservation_outcome(
    tx: &mut Transaction<'_, Postgres>,
    reservations: &str,
    waiting: &str,
    request: &ReserveRequest<'_>,
    now: i64,
) -> Result<Option<ReserveOutcome>, FleetError> {
    let Some(existing) = get_reservation_tx(tx, reservations, request.reservation_id).await? else {
        return Ok(None);
    };
    let project: Option<String> = sqlx::query_scalar(&format!("SELECT project_id FROM {reservations} WHERE reservation_id=$1"))
        .bind(request.reservation_id).fetch_one(&mut **tx).await?;
    if project.as_deref() == Some(request.project_id)
        && existing.state == ReservationState::Reserved
        && existing.lease_expires_at_ms > now
        && existing.fence.owner_id == request.owner_id
        && existing.fence.work_id == request.work_id
        && existing.fence.repo_id == request.repo_id
        && existing.role == request.role
        && existing.provider == request.provider
        && existing.model == request.model
        && existing.effort.as_deref() == request.effort
        && existing.model_tier == request.model_tier
        && existing.resources == request.resources
        && existing.reserved_slots == request.reserved_slots
    {
        return Ok(Some(ReserveOutcome::Granted(existing)));
    }
    if matches!(
        existing.state,
        ReservationState::Reserved | ReservationState::Running
    ) {
        sqlx::query(&format!("DELETE FROM {waiting} WHERE work_id=$1"))
            .bind(request.work_id)
            .execute(&mut **tx)
            .await?;
        return Ok(Some(ReserveOutcome::Rejected(BlockReason::DuplicateWork)));
    }
    Ok(None)
}

async fn duplicate_outcome(
    tx: &mut Transaction<'_, Postgres>,
    reservations: &str,
    waiting: &str,
    request: &ReserveRequest<'_>,
) -> Result<Option<ReserveOutcome>, FleetError> {
    let duplicate: Option<String> = sqlx::query_scalar(&format!("SELECT CASE WHEN work_id=$1 THEN 'work' ELSE 'owner' END FROM {reservations} WHERE (status IN ('running','reserved')) AND (work_id=$1 OR owner_id=$2) LIMIT 1"))
        .bind(request.work_id).bind(request.owner_id).fetch_optional(&mut **tx).await?;
    let Some(identity_kind) = duplicate else {
        return Ok(None);
    };
    let reason = if identity_kind == "work" {
        BlockReason::DuplicateWork
    } else {
        BlockReason::DuplicateOwner
    };
    sqlx::query(&format!("DELETE FROM {waiting} WHERE work_id=$1"))
        .bind(request.work_id)
        .execute(&mut **tx)
        .await?;
    Ok(Some(ReserveOutcome::Rejected(reason)))
}

pub async fn promote(
    pool: &PgPool,
    schema_name: &str,
    fence: &ReservationFence,
    worker_id: &str,
    provider_run_id: &str,
) -> Result<PromotionOutcome, FleetError> {
    validate_fence(fence)?;
    validate_opaque(worker_id)?;
    validate_opaque(provider_run_id)?;
    let reservations = schema::reservations_table(schema_name)?;
    let state = schema::state_table(schema_name)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let now = db_now(&mut tx).await?;
    let row = match fenced_row(&mut tx, &reservations, fence).await? {
        Some(row) => row,
        None => return Err(FleetError::StaleReservation),
    };
    let status: String = row.try_get("status")?;
    let expires: i64 = row.try_get("lease_expires_at_ms")?;
    if status != "reserved" || expires <= now {
        return Err(FleetError::StaleReservation);
    }
    let tier = parse_model_tier(&row.try_get::<String, _>("model_tier")?)?;
    if tier == ModelTier::SolLow {
        let policy_row = sqlx::query(&format!("SELECT global_cap,sol_low_auto_ratio,budget_builds,budget_gpu_slots,budget_memory_bytes::text AS memory_bytes,budget_disk_bytes::text AS disk_bytes FROM {state} WHERE singleton_id=TRUE"))
            .fetch_one(&mut *tx).await?;
        let policy = policy_from_state(&policy_row)?;
        let running_auto: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM {reservations} WHERE status='running' AND model_tier='auto'"
        ))
        .fetch_one(&mut *tx)
        .await?;
        let active_sol: i64 = sqlx::query_scalar(&format!("SELECT COALESCE(SUM(reserved_slots),0) FROM {reservations} WHERE model_tier='sol_low' AND (status='running' OR (status='reserved' AND lease_expires_at_ms>$2)) AND reservation_id<>$1")).bind(&fence.reservation_id).bind(now).fetch_one(&mut *tx).await?;
        if u64::try_from(active_sol).map_err(|_| FleetError::InvalidState)?
            >= u64::from(policy.sol_low_capacity(
                u32::try_from(running_auto).map_err(|_| FleetError::AccountingOverflow)?,
            ))
        {
            tx.commit().await?;
            return Ok(PromotionOutcome::Rejected(BlockReason::SolLowRatio));
        }
    }
    sqlx::query(&format!("UPDATE {reservations} SET status='running',worker_id=$4,provider_run_id=$5,started_at_ms=$6,updated_at_ms=$6 WHERE reservation_id=$1 AND generation=$2 AND owner_id=$3 AND status='reserved'"))
        .bind(&fence.reservation_id).bind(fence.generation).bind(&fence.owner_id).bind(worker_id).bind(provider_run_id).bind(now).execute(&mut *tx).await?;
    let reservation = get_reservation_tx(&mut tx, &reservations, &fence.reservation_id)
        .await?
        .ok_or(FleetError::InvalidState)?;
    let event = FleetMetricEvent {
        event_id: metric_event_id(&reservation.fence, "started"),
        reservation_id: fence.reservation_id.clone(),
        generation: fence.generation,
        kind: FleetMetricKind::WorkerStarted,
        occurred_at_ms: now,
        model_tier: reservation.model_tier,
        owner_id: fence.owner_id.clone(),
        worker_id: Some(worker_id.to_owned()),
        outcome: None,
    };
    record_event_in_tx(&mut tx, schema_name, &event).await?;
    tx.commit().await?;
    Ok(PromotionOutcome::Promoted(reservation))
}

pub async fn renew(
    pool: &PgPool,
    schema_name: &str,
    fence: &ReservationFence,
    lease_ms: i64,
) -> Result<bool, FleetError> {
    validate_fence(fence)?;
    validate_lease(lease_ms)?;
    let reservations = schema::reservations_table(schema_name)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let now = db_now(&mut tx).await?;
    let result=sqlx::query(&format!("UPDATE {reservations} SET lease_expires_at_ms=$5,updated_at_ms=$4 WHERE reservation_id=$1 AND generation=$2 AND owner_id=$3 AND status IN ('reserved','running') AND lease_expires_at_ms>$4"))
        .bind(&fence.reservation_id).bind(fence.generation).bind(&fence.owner_id).bind(now).bind(now.checked_add(lease_ms).ok_or(FleetError::InvalidLease)?)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(result.rows_affected() == 1)
}

pub async fn release(
    pool: &PgPool,
    schema_name: &str,
    fence: &ReservationFence,
    outcome: TerminalOutcome,
) -> Result<Option<FleetReceipt>, FleetError> {
    validate_fence(fence)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let receipt = release_in_tx(&mut tx, schema_name, fence, outcome).await?;
    tx.commit().await?;
    Ok(receipt)
}

pub async fn release_with_lane(
    pool: &PgPool,
    schema_name: &str,
    fence: &ReservationFence,
    outcome: TerminalOutcome,
    org: &str,
    project: &str,
) -> Result<Option<FleetReceipt>, FleetError> {
    validate_fence(fence)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let receipt = release_in_tx(&mut tx, schema_name, fence, outcome).await?;
    if receipt.is_some() {
        sqlx::query("DELETE FROM factory_lane_admissions a WHERE a.org_id=$1 AND a.factory_project_id=$2 AND a.reservation_id=$3 AND NOT EXISTS (SELECT 1 FROM scarlett.event e WHERE e.org_id=a.org_id AND e.factory_project_id=a.factory_project_id AND e.work_item_id=a.work_item_id AND e.kind='run_start')")
            .bind(org).bind(project).bind(&fence.reservation_id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(receipt)
}

pub(super) async fn release_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    schema_name: &str,
    fence: &ReservationFence,
    outcome: TerminalOutcome,
) -> Result<Option<FleetReceipt>, FleetError> {
    let reservations = schema::reservations_table(schema_name)?;
    let heartbeats = schema::heartbeat_table(schema_name)?;
    let now = db_now(tx).await?;
    let Some(row) = fenced_row(tx, &reservations, fence).await? else {
        return Ok(None);
    };
    let status: String = row.try_get("status")?;
    if !matches!(status.as_str(), "reserved" | "running") {
        return Ok(None);
    }
    sqlx::query(&format!("UPDATE {reservations} SET status=$4,outcome=$5,ended_at_ms=$6,updated_at_ms=$6 WHERE reservation_id=$1 AND generation=$2 AND owner_id=$3"))
        .bind(&fence.reservation_id).bind(fence.generation).bind(&fence.owner_id).bind(terminal_state(outcome)).bind(outcome_name(outcome)).bind(now).execute(&mut **tx).await?;
    sqlx::query(&format!(
        "DELETE FROM {heartbeats} WHERE reservation_id=$1 AND generation=$2"
    ))
    .bind(&fence.reservation_id)
    .bind(fence.generation)
    .execute(&mut **tx)
    .await?;
    let receipt = FleetReceipt {
        fence: fence.clone(),
        state: state_from_terminal(outcome),
        outcome,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        effort: row.try_get("effort")?,
    };
    let kind = match outcome {
        TerminalOutcome::Succeeded | TerminalOutcome::Failed => FleetMetricKind::WorkerSettled,
        TerminalOutcome::Cancelled => FleetMetricKind::WorkerCancelled,
        TerminalOutcome::Expired => FleetMetricKind::LeaseExpired,
    };
    let metric_outcome = match outcome {
        TerminalOutcome::Succeeded => Some(crate::fleet_metrics::FleetMetricOutcome::Succeeded),
        TerminalOutcome::Failed => Some(crate::fleet_metrics::FleetMetricOutcome::Failed),
        TerminalOutcome::Cancelled => Some(crate::fleet_metrics::FleetMetricOutcome::Cancelled),
        TerminalOutcome::Expired => Some(crate::fleet_metrics::FleetMetricOutcome::Expired),
    };
    record_event_in_tx(
        tx,
        schema_name,
        &FleetMetricEvent {
            event_id: metric_event_id(fence, "terminal"),
            reservation_id: fence.reservation_id.clone(),
            generation: fence.generation,
            kind,
            occurred_at_ms: now,
            model_tier: parse_model_tier(&row.try_get::<String, _>("model_tier")?)?,
            owner_id: fence.owner_id.clone(),
            worker_id: fence.worker_id.clone(),
            outcome: metric_outcome,
        },
    )
    .await?;
    Ok(Some(receipt))
}

pub async fn recover_stale(
    pool: &PgPool,
    schema_name: &str,
    limit: u16,
) -> Result<u64, FleetError> {
    if limit == 0 || limit > MAX_RECOVERY_BATCH {
        return Err(FleetError::InvalidRequest);
    };
    let heartbeats = schema::heartbeat_table(schema_name)?;
    let deleted=sqlx::query(&format!("WITH stale AS (SELECT reservation_id,generation FROM {heartbeats} WHERE lease_expires_at_ms <= {} ORDER BY lease_expires_at_ms,reservation_id,generation LIMIT $1 FOR UPDATE SKIP LOCKED) DELETE FROM {heartbeats} h USING stale WHERE h.reservation_id=stale.reservation_id AND h.generation=stale.generation", schema::NOW_MS))
        .bind(i64::from(limit)).execute(pool).await?.rows_affected();
    Ok(deleted)
}

pub async fn recover_expired(
    pool: &PgPool,
    schema_name: &str,
    limit: u16,
) -> Result<u64, FleetError> {
    if limit == 0 || limit > MAX_RECOVERY_BATCH {
        return Err(FleetError::InvalidRequest);
    };
    let reservations = schema::reservations_table(schema_name)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let now = db_now(&mut tx).await?;
    let expired=sqlx::query(&format!("WITH eligible AS (SELECT r.reservation_id,r.generation,r.owner_id,r.model_tier,r.worker_id,r.provider_run_id FROM {reservations} r WHERE r.lease_expires_at_ms<=$1 AND r.status='reserved' ORDER BY r.lease_expires_at_ms,r.reservation_id LIMIT $2 FOR UPDATE OF r SKIP LOCKED) UPDATE {reservations} r SET status='expired',outcome='expired',ended_at_ms=$1,updated_at_ms=$1 FROM eligible WHERE r.reservation_id=eligible.reservation_id AND r.generation=eligible.generation AND r.status IN ('reserved','running') AND r.lease_expires_at_ms<=$1 RETURNING r.reservation_id,r.generation,r.owner_id,r.model_tier,r.worker_id"))
        .bind(now).bind(i64::from(limit)).fetch_all(&mut *tx).await?;
    for row in &expired {
        let id: String = row.try_get("reservation_id")?;
        let generation: i64 = row.try_get("generation")?;
        let owner: String = row.try_get("owner_id")?;
        let tier = parse_model_tier(&row.try_get::<String, _>("model_tier")?)?;
        let worker: Option<String> = row.try_get("worker_id")?;
        let fence = ReservationFence {
            reservation_id: id.clone(),
            generation,
            owner_id: owner.clone(),
            work_id: String::new(),
            repo_id: String::new(),
            worker_id: worker.clone(),
        };
        let event = FleetMetricEvent {
            event_id: metric_event_id(&fence, "terminal"),
            reservation_id: id,
            generation,
            kind: FleetMetricKind::LeaseExpired,
            occurred_at_ms: now,
            model_tier: tier,
            owner_id: owner,
            worker_id: worker,
            outcome: Some(crate::fleet_metrics::FleetMetricOutcome::Expired),
        };
        record_event_in_tx(&mut tx, schema_name, &event).await?;
        let heartbeats = schema::heartbeat_table(schema_name)?;
        sqlx::query(&format!(
            "DELETE FROM {heartbeats} WHERE reservation_id=$1 AND generation=$2"
        ))
        .bind(&event.reservation_id)
        .bind(event.generation)
        .execute(&mut *tx)
        .await?;
    }
    let count = u64::try_from(expired.len()).map_err(|_| FleetError::AccountingOverflow)?;
    tx.commit().await?;
    Ok(count)
}

pub async fn get_reservation(
    pool: &PgPool,
    schema_name: &str,
    reservation_id: &str,
) -> Result<Option<FleetReservation>, FleetError> {
    validate_opaque(reservation_id)?;
    let reservations = schema::reservations_table(schema_name)?;
    let row=sqlx::query(&format!("SELECT reservation_id,generation,work_id,owner_id,repo_id,role,provider,model,effort,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes::text AS resource_memory_bytes,resource_disk_bytes::text AS resource_disk_bytes,reserved_slots,status,lease_expires_at_ms,created_at_ms,updated_at_ms,started_at_ms,ended_at_ms,worker_id,provider_run_id,outcome FROM {reservations} WHERE reservation_id=$1")).bind(reservation_id).fetch_optional(pool).await?;
    row.map(|row| reservation_from_row(&row)).transpose()
}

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

fn validate_reserve_request(request: &ReserveRequest<'_>) -> Result<(), FleetError> {
    for value in [
        request.project_id,
        request.reservation_id,
        request.work_id,
        request.owner_id,
        request.repo_id,
    ] {
        validate_opaque(value)?;
    }
    validate_text(request.role, 128)?;
    validate_text(request.provider, 128)?;
    validate_text(request.model, 256)?;
    if let Some(effort) = request.effort {
        validate_text(effort, 64)?;
    }
    validate_lease(request.lease_ms)?;
    if request.reserved_slots != 1 {
        return Err(FleetError::InvalidRequest);
    };
    Ok(())
}
fn validate_lease(value: i64) -> Result<(), FleetError> {
    if !(MIN_LEASE_MS..=MAX_LEASE_MS).contains(&value) {
        Err(FleetError::InvalidLease)
    } else {
        Ok(())
    }
}
pub(super) fn validate_opaque(value: &str) -> Result<(), FleetError> {
    if value.is_empty()
        || value.len() > 512
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    {
        Err(FleetError::InvalidRequest)
    } else {
        Ok(())
    }
}
pub(super) fn validate_text(value: &str, max: usize) -> Result<(), FleetError> {
    if value.is_empty() || value.len() > max || value.chars().any(char::is_control) {
        Err(FleetError::InvalidRequest)
    } else {
        Ok(())
    }
}
fn validate_fence(fence: &ReservationFence) -> Result<(), FleetError> {
    validate_opaque(&fence.reservation_id)?;
    validate_opaque(&fence.owner_id)?;
    validate_opaque(&fence.work_id)?;
    validate_opaque(&fence.repo_id)?;
    if fence.generation < 1 {
        Err(FleetError::InvalidRequest)
    } else {
        Ok(())
    }
}
pub(super) async fn db_now(tx: &mut Transaction<'_, Postgres>) -> Result<i64, FleetError> {
    Ok(
        sqlx::query_scalar("SELECT (EXTRACT(EPOCH FROM clock_timestamp())*1000)::bigint")
            .fetch_one(&mut **tx)
            .await?,
    )
}
async fn expire_one_id(
    tx: &mut Transaction<'_, Postgres>,
    schema_name: &str,
    table: &str,
    id: &str,
    now: i64,
) -> Result<(), FleetError> {
    let row=sqlx::query(&format!("UPDATE {table} SET status='expired',outcome='expired',ended_at_ms=$2,updated_at_ms=$2 WHERE reservation_id=$1 AND status='reserved' AND lease_expires_at_ms<=$2 RETURNING reservation_id,generation,owner_id,model_tier,worker_id")).bind(id).bind(now).fetch_optional(&mut **tx).await?;
    if let Some(row) = row {
        let reservation_id: String = row.try_get("reservation_id")?;
        let generation: i64 = row.try_get("generation")?;
        let owner_id: String = row.try_get("owner_id")?;
        let tier = parse_model_tier(&row.try_get::<String, _>("model_tier")?)?;
        let worker_id: Option<String> = row.try_get("worker_id")?;
        let fence = ReservationFence {
            reservation_id: reservation_id.clone(),
            generation,
            owner_id: owner_id.clone(),
            work_id: String::new(),
            repo_id: String::new(),
            worker_id: worker_id.clone(),
        };
        let event = FleetMetricEvent {
            event_id: metric_event_id(&fence, "terminal"),
            reservation_id,
            generation,
            kind: FleetMetricKind::LeaseExpired,
            occurred_at_ms: now,
            model_tier: tier,
            owner_id,
            worker_id,
            outcome: Some(crate::fleet_metrics::FleetMetricOutcome::Expired),
        };
        record_event_in_tx(tx, schema_name, &event).await?;
        let heartbeats = schema::heartbeat_table(schema_name)?;
        sqlx::query(&format!(
            "DELETE FROM {heartbeats} WHERE reservation_id=$1 AND generation=$2"
        ))
        .bind(&event.reservation_id)
        .bind(event.generation)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}
async fn expire_matching_stale(
    tx: &mut Transaction<'_, Postgres>,
    schema_name: &str,
    table: &str,
    work_id: &str,
    owner_id: &str,
    now: i64,
) -> Result<(), FleetError> {
    let expired=sqlx::query(&format!("UPDATE {table} SET status='expired',outcome='expired',ended_at_ms=$3,updated_at_ms=$3 WHERE status='reserved' AND lease_expires_at_ms<=$3 AND (work_id=$1 OR owner_id=$2) RETURNING reservation_id,generation,owner_id,model_tier,worker_id"))
        .bind(work_id).bind(owner_id).bind(now).fetch_all(&mut **tx).await?;
    for row in expired {
        let reservation_id: String = row.try_get("reservation_id")?;
        let generation: i64 = row.try_get("generation")?;
        let owner_id: String = row.try_get("owner_id")?;
        let tier = parse_model_tier(&row.try_get::<String, _>("model_tier")?)?;
        let worker_id: Option<String> = row.try_get("worker_id")?;
        let fence = ReservationFence {
            reservation_id: reservation_id.clone(),
            generation,
            owner_id: owner_id.clone(),
            work_id: String::new(),
            repo_id: String::new(),
            worker_id: worker_id.clone(),
        };
        let event = FleetMetricEvent {
            event_id: metric_event_id(&fence, "terminal"),
            reservation_id,
            generation,
            kind: FleetMetricKind::LeaseExpired,
            occurred_at_ms: now,
            model_tier: tier,
            owner_id,
            worker_id,
            outcome: Some(crate::fleet_metrics::FleetMetricOutcome::Expired),
        };
        record_event_in_tx(tx, schema_name, &event).await?;
        let heartbeats = schema::heartbeat_table(schema_name)?;
        sqlx::query(&format!(
            "DELETE FROM {heartbeats} WHERE reservation_id=$1 AND generation=$2"
        ))
        .bind(&event.reservation_id)
        .bind(event.generation)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}
async fn next_generation(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    id: &str,
) -> Result<i64, FleetError> {
    let generation: Option<i64> = sqlx::query_scalar(&format!(
        "SELECT generation FROM {table} WHERE reservation_id=$1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    match generation {
        Some(value) => value.checked_add(1).ok_or(FleetError::AccountingOverflow),
        None => Ok(1),
    }
}
async fn fenced_row(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    fence: &ReservationFence,
) -> Result<Option<sqlx::postgres::PgRow>, FleetError> {
    Ok(sqlx::query(&format!("SELECT reservation_id,generation,work_id,owner_id,repo_id,role,provider,model,effort,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes::text AS resource_memory_bytes,resource_disk_bytes::text AS resource_disk_bytes,reserved_slots,status,lease_expires_at_ms,created_at_ms,updated_at_ms,started_at_ms,ended_at_ms,worker_id,provider_run_id,outcome FROM {table} WHERE reservation_id=$1 AND generation=$2 AND owner_id=$3 AND work_id=$4 AND repo_id=$5 FOR UPDATE")).bind(&fence.reservation_id).bind(fence.generation).bind(&fence.owner_id).bind(&fence.work_id).bind(&fence.repo_id).fetch_optional(&mut **tx).await?)
}
pub(super) async fn get_reservation_tx(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    id: &str,
) -> Result<Option<FleetReservation>, FleetError> {
    let row=sqlx::query(&format!("SELECT reservation_id,generation,work_id,owner_id,repo_id,role,provider,model,effort,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes::text AS resource_memory_bytes,resource_disk_bytes::text AS resource_disk_bytes,reserved_slots,status,lease_expires_at_ms,created_at_ms,updated_at_ms,started_at_ms,ended_at_ms,worker_id,provider_run_id,outcome FROM {table} WHERE reservation_id=$1")).bind(id).fetch_optional(&mut **tx).await?;
    row.map(|row| reservation_from_row(&row)).transpose()
}
pub(super) fn reservation_from_row(
    row: &sqlx::postgres::PgRow,
) -> Result<FleetReservation, FleetError> {
    let status: String = row.try_get("status")?;
    let fence = ReservationFence {
        reservation_id: row.try_get("reservation_id")?,
        generation: row.try_get("generation")?,
        owner_id: row.try_get("owner_id")?,
        work_id: row.try_get("work_id")?,
        repo_id: row.try_get("repo_id")?,
        worker_id: row.try_get("worker_id")?,
    };
    let resources = ResourceCharge {
        builds: u16::try_from(row.try_get::<i32, _>("resource_builds")?)
            .map_err(|_| FleetError::InvalidState)?,
        gpu_slots: u16::try_from(row.try_get::<i32, _>("resource_gpu_slots")?)
            .map_err(|_| FleetError::InvalidState)?,
        memory_bytes: row
            .try_get::<String, _>("resource_memory_bytes")?
            .parse()
            .map_err(|_| FleetError::InvalidState)?,
        disk_bytes: row
            .try_get::<String, _>("resource_disk_bytes")?
            .parse()
            .map_err(|_| FleetError::InvalidState)?,
    };
    let state = match status.as_str() {
        "reserved" => ReservationState::Reserved,
        "running" => ReservationState::Running,
        "expired" => ReservationState::Expired,
        "completed" => ReservationState::Completed,
        "cancelled" => ReservationState::Cancelled,
        _ => return Err(FleetError::InvalidState),
    };
    Ok(FleetReservation {
        fence,
        role: row.try_get("role")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        effort: row.try_get("effort")?,
        model_tier: parse_model_tier(&row.try_get::<String, _>("model_tier")?)?,
        resources,
        reserved_slots: u16::try_from(row.try_get::<i16, _>("reserved_slots")?)
            .map_err(|_| FleetError::InvalidState)?,
        lease_expires_at_ms: row.try_get("lease_expires_at_ms")?,
        state,
    })
}
fn outcome_from_reservation(value: FleetReservation) -> ReserveOutcome {
    ReserveOutcome::Granted(value)
}
fn state_from_terminal(outcome: TerminalOutcome) -> ReservationState {
    match outcome {
        TerminalOutcome::Succeeded | TerminalOutcome::Failed => ReservationState::Completed,
        TerminalOutcome::Cancelled => ReservationState::Cancelled,
        TerminalOutcome::Expired => ReservationState::Expired,
    }
}
fn terminal_state(outcome: TerminalOutcome) -> &'static str {
    match outcome {
        TerminalOutcome::Succeeded | TerminalOutcome::Failed => "completed",
        TerminalOutcome::Cancelled => "cancelled",
        TerminalOutcome::Expired => "expired",
    }
}
fn outcome_name(outcome: TerminalOutcome) -> &'static str {
    match outcome {
        TerminalOutcome::Succeeded => "succeeded",
        TerminalOutcome::Failed => "failed",
        TerminalOutcome::Cancelled => "cancelled",
        TerminalOutcome::Expired => "expired",
    }
}
pub(super) fn work_item_from_row(
    row: &sqlx::postgres::PgRow,
    tier: ModelTier,
) -> Result<WorkItem, FleetError> {
    let resources = ResourceCharge {
        builds: u16::try_from(row.try_get::<i32, _>("resource_builds")?)
            .map_err(|_| FleetError::InvalidState)?,
        gpu_slots: u16::try_from(row.try_get::<i32, _>("resource_gpu_slots")?)
            .map_err(|_| FleetError::InvalidState)?,
        memory_bytes: row
            .try_get::<String, _>("resource_memory_bytes")?
            .parse()
            .map_err(|_| FleetError::InvalidState)?,
        disk_bytes: row
            .try_get::<String, _>("resource_disk_bytes")?
            .parse()
            .map_err(|_| FleetError::InvalidState)?,
    };
    Ok(WorkItem::new(
        WorkId::try_new(row.try_get::<String, _>("work_id")?)?,
        OwnerId::try_new(row.try_get::<String, _>("owner_id")?)?,
        RepoId::try_new(row.try_get::<String, _>("repo_id")?)?,
        Role::try_new(row.try_get::<String, _>("role")?)?,
        Timestamp::from_millis(
            u64::try_from(row.try_get::<i64, _>("first_seen_ms")?)
                .map_err(|_| FleetError::InvalidState)?,
        ),
        resources,
        tier,
    ))
}
async fn active_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    state_row: &sqlx::postgres::PgRow,
    now: i64,
) -> Result<FleetSnapshot, FleetError> {
    let mut snapshot = FleetSnapshot::new();
    let rows=sqlx::query(&format!("SELECT reservation_id,generation,work_id,owner_id,repo_id,role,provider,model,effort,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes::text AS resource_memory_bytes,resource_disk_bytes::text AS resource_disk_bytes,reserved_slots,status,lease_expires_at_ms,created_at_ms,updated_at_ms,started_at_ms,ended_at_ms,worker_id,provider_run_id,outcome FROM {table} WHERE status='running' OR (status='reserved' AND lease_expires_at_ms>$1) ORDER BY reservation_id LIMIT 401")).bind(now).fetch_all(&mut **tx).await?;
    if rows.len() > 400 {
        return Err(FleetError::InvalidState);
    }
    for row in rows {
        let reservation = reservation_from_row(&row)?;
        if reservation.state == ReservationState::Running {
            snapshot.running.push(WorkerRecord {
                worker_id: reservation
                    .fence
                    .worker_id
                    .clone()
                    .ok_or(FleetError::InvalidState)?,
                owner_id: OwnerId::try_new(reservation.fence.owner_id.clone())?,
                repo_id: RepoId::try_new(reservation.fence.repo_id.clone())?,
                role: Role::try_new(reservation.role.clone())?,
                model_tier: reservation.model_tier,
                resources: reservation.resources,
            });
        } else {
            snapshot.reservations.push(ReservationRecord {
                reservation_id: reservation.fence.reservation_id,
                owner_id: OwnerId::try_new(reservation.fence.owner_id)?,
                reserved_slots: reservation.reserved_slots,
                model_tier: reservation.model_tier,
                resources: reservation.resources,
            });
        }
    }
    let repo: Option<String> = state_row.try_get("repo_cursor")?;
    let role: Option<String> = state_row.try_get("role_cursor")?;
    snapshot.repo_cursor = repo.map(RepoId::new);
    snapshot.role_cursor = role.map(Role::new);
    let _ = now;
    Ok(snapshot)
}
fn policy_from_state(row: &sqlx::postgres::PgRow) -> Result<FleetPolicy, FleetError> {
    FleetPolicy::new(
        u16::try_from(row.try_get::<i16, _>("global_cap")?)
            .map_err(|_| FleetError::InvalidState)?,
        u16::try_from(row.try_get::<i16, _>("sol_low_auto_ratio")?)
            .map_err(|_| FleetError::InvalidState)?,
        ResourceBudget {
            builds: u16::try_from(row.try_get::<i32, _>("budget_builds")?)
                .map_err(|_| FleetError::InvalidState)?,
            gpu_slots: u16::try_from(row.try_get::<i32, _>("budget_gpu_slots")?)
                .map_err(|_| FleetError::InvalidState)?,
            memory_bytes: row
                .try_get::<String, _>("memory_bytes")?
                .parse()
                .map_err(|_| FleetError::InvalidState)?,
            disk_bytes: row
                .try_get::<String, _>("disk_bytes")?
                .parse()
                .map_err(|_| FleetError::InvalidState)?,
        },
    )
    .map_err(FleetError::from)
}
async fn persist_cursors(
    tx: &mut Transaction<'_, Postgres>,
    schema_name: &str,
    plan: &FleetPlan,
    _now: i64,
) -> Result<(), FleetError> {
    let state = schema::state_table(schema_name)?;
    sqlx::query(&format!(
        "UPDATE {state} SET repo_cursor=$1,role_cursor=$2 WHERE singleton_id=TRUE"
    ))
    .bind(plan.next_repo_cursor.as_ref().map(RepoId::as_str))
    .bind(plan.next_role_cursor.as_ref().map(Role::as_str))
    .execute(&mut **tx)
    .await?;
    Ok(())
}
async fn persist_request_cursor(
    tx: &mut Transaction<'_, Postgres>,
    schema_name: &str,
    repo: &str,
    role: &str,
) -> Result<(), FleetError> {
    let state = schema::state_table(schema_name)?;
    sqlx::query(&format!(
        "UPDATE {state} SET repo_cursor=$1,role_cursor=$2 WHERE singleton_id=TRUE"
    ))
    .bind(repo)
    .bind(role)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
fn metric_event_id(fence: &ReservationFence, kind: &str) -> String {
    format!("fleet:{}:{}:{kind}", fence.reservation_id, fence.generation)
}
