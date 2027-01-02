use scarlett_core::fleet::{
    BlockReason, DecisionResult, FleetPlan, FleetPolicy, FleetSnapshot, ModelTier, OwnerId, RepoId,
    ReservationRecord, ResourceBudget, ResourceCharge, Role, Timestamp, WorkId, WorkItem,
    WorkerRecord,
};
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgRow};

use super::queue;
use super::schema::{self, lock_fleet_state};
use super::{
    FleetError, FleetReceipt, FleetReservation, MAX_LEASE_MS, MIN_LEASE_MS,
    PromotionOutcome, ReservationFence, ReservationState,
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
    reserve_inner(pool, schema_name, request, lane, None).await
}

pub(crate) async fn reserve_inner(pool: &PgPool, schema_name: &str, request: ReserveRequest<'_>,
    lane: Option<super::LaneAdmission<'_>>, placement: Option<super::scheduler::Placement<'_>>,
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
    if let Some(p) = placement && !super::scheduler::choose(&mut tx, p, &request).await? {
        let pos = queue::position(&mut tx, &waiting, request.work_id, now).await?;
        sqlx::query(&format!("DELETE FROM {waiting} WHERE work_id=$1")).bind(request.work_id).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(ReserveOutcome::Waiting(pos));
    }
    if pause {
        let pos = queue::position(&mut tx, &waiting, request.work_id, now).await?;
        tx.commit().await?;
        return Ok(ReserveOutcome::Waiting(pos));
    }
    let outcome = apply_plan(
        &mut tx, schema_name, &reservations, &waiting, &state_row, &request, generation, now, lane,
    ).await?;
    record_admission(&mut tx, schema_name, &request, &outcome, now).await?;
    if let Some(p) = placement { super::scheduler::record(&mut tx, p, &request, &outcome).await?; }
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
    lane: Option<super::LaneAdmission<'_>>,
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
            if let Some(lane) = lane
                && !super::lane_admission::reserve(
                    tx, lane.org_id, request.project_id, request.work_id, lane.tier,
                    request.reservation_id, reservations,
                ).await?
            {
                sqlx::query(&format!("DELETE FROM {waiting} WHERE work_id=$1"))
                    .bind(request.work_id).execute(&mut **tx).await?;
                return Ok(ReserveOutcome::Rejected(BlockReason::Capacity));
            }
            if let Some(lane) = lane { super::model_qualification::admit(tx, lane.org_id, &request).await?; }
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

            let reservation = get_reservation_tx(tx, reservations, request.reservation_id)
                .await?
                .ok_or(FleetError::InvalidState)?;
            Ok(outcome_from_reservation(reservation))
        }
        Some(DecisionResult::Blocked(reason)) => {
            if lane.is_some() && (matches!(reason, BlockReason::Capacity | BlockReason::SolLowRatio)
                || (reason == BlockReason::ResourceBudget && policy.budgets.contains(request.resources))) {
                return Ok(ReserveOutcome::Waiting(queue::position(tx, waiting, request.work_id, now).await?));
            }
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
        let state = schema::state_table(schema_name)?;
        sqlx::query(&format!("UPDATE {state} SET repo_cursor=$1,role_cursor=$2 WHERE singleton_id=TRUE"))
            .bind(request.repo_id).bind(request.role).execute(&mut **tx).await?;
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
        super::lane_admission::release(&mut tx, org, project, fence).await?;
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
    if !matches!(status.as_str(), "reserved" | "running")
        || (outcome == TerminalOutcome::Succeeded && row.try_get::<i64, _>("lease_expires_at_ms")? <= now)
    {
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
    if matches!(request.model_tier, ModelTier::LocalGpu | ModelTier::Mid | ModelTier::Smart) {
        let identity = crate::fleet_identity::ProviderIdentity::new(
            request.provider, request.model, request.effort.map(str::to_owned),
        ).map_err(|_| FleetError::InvalidRequest)?;
        if identity.model_tier() != request.model_tier
            || request.model_tier == ModelTier::LocalGpu && request.resources.gpu_slots == 0
        {
            return Err(FleetError::InvalidRequest);
        }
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
fn metric_event_id(fence: &ReservationFence, kind: &str) -> String {
    format!("fleet:{}:{}:{kind}", fence.reservation_id, fence.generation)
}
