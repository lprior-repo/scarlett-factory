use scarlett_core::fleet::{
    BlockReason, FleetPlan, FleetPolicy, FleetSnapshot, IntakeState, ModelTier, OwnerId,
    RepairAction, RepoId, ReservationRecord, ResourceCharge, Role, Timestamp, WorkId, WorkItem,
    WorkState, WorkerRecord,
};
use sqlx::{PgPool, Row};

use super::{
    model::{FleetError, FleetStatusSnapshot, IntakePauseState, parse_model_tier},
    schema::{self, lock_fleet_state},
};

const STATUS_QUEUE_LIMIT: i64 = 256;
const STATUS_RESERVATION_LIMIT: i64 = 401;
const CENSUS_FRESHNESS_MS: i64 = 30_000;

fn read_policy(state: &sqlx::postgres::PgRow) -> Result<FleetPolicy, FleetError> {
    FleetPolicy::new(
        u16::try_from(state.try_get::<i16, _>("global_cap")?)
            .map_err(|_| FleetError::InvalidState)?,
        u16::try_from(state.try_get::<i16, _>("sol_low_auto_ratio")?)
            .map_err(|_| FleetError::InvalidState)?,
        scarlett_core::fleet::ResourceBudget {
            builds: u16::try_from(state.try_get::<i32, _>("budget_builds")?)
                .map_err(|_| FleetError::InvalidState)?,
            gpu_slots: u16::try_from(state.try_get::<i32, _>("budget_gpu_slots")?)
                .map_err(|_| FleetError::InvalidState)?,
            memory_bytes: parse_budget(&state.try_get::<String, _>("budget_memory_bytes")?)?,
            disk_bytes: parse_budget(&state.try_get::<String, _>("budget_disk_bytes")?)?,
        },
    )
    .map_err(Into::into)
}

struct Census {
    complete: bool,
    actual_running: u16,
    resources: Option<ResourceCharge>,
}

async fn read_census(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    observations_table: &str,
    observation_runs_table: &str,
    observation_id: &str,
    observed_at_ms: i64,
    state_complete: bool,
    db_now_ms: i64,
) -> Result<Census, FleetError> {
    let census_run_complete: Option<bool> = sqlx::query_scalar(&format!(
        "SELECT complete FROM {observation_runs_table} WHERE observation_id=$1 AND observed_at_ms=$2"
    ))
    .bind(observation_id)
    .bind(observed_at_ms)
    .fetch_optional(&mut **tx)
    .await?;
    let complete = state_complete
        && census_run_complete == Some(true)
        && observed_at_ms >= db_now_ms.saturating_sub(CENSUS_FRESHNESS_MS)
        && observed_at_ms <= db_now_ms
        && db_now_ms
            .checked_sub(observed_at_ms)
            .is_some_and(|age| age <= CENSUS_FRESHNESS_MS);
    if !complete {
        return Ok(Census {
            complete,
            actual_running: 0,
            resources: None,
        });
    }
    let counts = sqlx::query(&format!(
        "SELECT COUNT(*)::bigint AS total, COUNT(*) FILTER (WHERE complete=TRUE)::bigint AS complete FROM {observations_table} WHERE observation_id=$1 AND observed_at_ms=$2"
    ))
    .bind(observation_id)
    .bind(observed_at_ms)
    .fetch_one(&mut **tx)
    .await?;
    let total = nonnegative_u64(counts.try_get("total")?)?;
    let complete_count = nonnegative_u64(counts.try_get("complete")?)?;
    if total != complete_count || total > 400 {
        return Err(FleetError::InvalidState);
    }
    let total = u16::try_from(total).map_err(|_| FleetError::AccountingOverflow)?;
    let census_rows = sqlx::query(&format!(
        "SELECT resource_builds, resource_gpu_slots, resource_memory_bytes::text AS resource_memory_bytes, resource_disk_bytes::text AS resource_disk_bytes FROM {observations_table} WHERE observation_id=$1 AND observed_at_ms=$2 AND complete=TRUE ORDER BY worker_id LIMIT 401"
    ))
    .bind(observation_id)
    .bind(observed_at_ms)
    .fetch_all(&mut **tx)
    .await?;
    if census_rows.len() != usize::from(total) || census_rows.len() > 400 {
        return Err(FleetError::InvalidState);
    }
    let mut resources = ResourceCharge::ZERO;
    for row in &census_rows {
        resources = resources
            .checked_add(row_resources(row)?)
            .ok_or(FleetError::AccountingOverflow)?;
    }
    Ok(Census {
        complete,
        actual_running: total,
        resources: Some(resources),
    })
}

async fn read_reservations(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    reservations_table: &str,
    db_now_ms: i64,
) -> Result<Vec<sqlx::postgres::PgRow>, FleetError> {
    let reservations = sqlx::query(&format!(
        "SELECT reservation_id, owner_id, work_id, repo_id, role, model_tier, resource_builds, resource_gpu_slots, resource_memory_bytes::text AS resource_memory_bytes, resource_disk_bytes::text AS resource_disk_bytes, reserved_slots, status, worker_id FROM {reservations_table} WHERE status='running' OR (status='reserved' AND lease_expires_at_ms > $1) ORDER BY status, reservation_id LIMIT $2"
    ))
    .bind(db_now_ms)
    .bind(STATUS_RESERVATION_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    if reservations.len()
        >= usize::try_from(STATUS_RESERVATION_LIMIT).map_err(|_| FleetError::AccountingOverflow)?
    {
        return Err(FleetError::InvalidState);
    }
    Ok(reservations)
}

struct Waiting {
    parked: u64,
    oldest_queue_age_ms: Option<i64>,
    rows: Vec<sqlx::postgres::PgRow>,
}

async fn read_waiting(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    waiting_table: &str,
    now_ms: i64,
    repo_cursor: &Option<String>,
    role_cursor: &Option<String>,
) -> Result<Waiting, FleetError> {
    let queue_totals = sqlx::query(&format!(
        "SELECT COUNT(*) FILTER (WHERE work_state='parked')::bigint AS parked, MIN(first_seen_ms) AS oldest FROM {waiting_table} WHERE expires_at_ms > $1"
    ))
    .bind(now_ms)
    .fetch_one(&mut **tx)
    .await?;
    let parked = nonnegative_u64(queue_totals.try_get("parked")?)?;
    let oldest_seen: Option<i64> = queue_totals.try_get("oldest")?;
    let oldest_queue_age_ms = oldest_seen
        .map(|first_seen| {
            now_ms
                .checked_sub(first_seen)
                .filter(|age| *age >= 0)
                .ok_or(FleetError::InvalidState)
        })
        .transpose()?;
    let rows = sqlx::query(&format!(
        "SELECT work_id, owner_id, repo_id, role, model_tier, resource_builds, resource_gpu_slots, resource_memory_bytes::text AS resource_memory_bytes, resource_disk_bytes::text AS resource_disk_bytes, first_seen_ms, work_state FROM {waiting_table} WHERE expires_at_ms > $1 AND work_state IN ('ready','parked') ORDER BY CASE WHEN $2::text IS NOT NULL AND role > $2 THEN 0 ELSE 1 END, role, first_seen_ms, CASE WHEN $3::text IS NOT NULL AND repo_id > $3 THEN 0 ELSE 1 END, repo_id, work_id LIMIT $4"
    ))
    .bind(now_ms)
    .bind(role_cursor)
    .bind(repo_cursor)
    .bind(STATUS_QUEUE_LIMIT)
    .fetch_all(&mut **tx)
    .await?;
    Ok(Waiting {
        parked,
        oldest_queue_age_ms,
        rows,
    })
}

fn sol_low_drift(
    policy: &FleetPolicy,
    counts: &ReservationCounts,
) -> Result<(u16, i32), FleetError> {
    let target = u16::try_from(policy.sol_low_capacity(u32::from(counts.running_auto)))
        .map_err(|_| FleetError::AccountingOverflow)?;
    let active = u32::from(counts.running_sol_low)
        .checked_add(u32::from(counts.reserved_sol_low))
        .ok_or(FleetError::AccountingOverflow)?;
    let active = i32::try_from(active).map_err(|_| FleetError::AccountingOverflow)?;
    let drift = active
        .checked_sub(i32::from(target))
        .ok_or(FleetError::AccountingOverflow)?;
    Ok((target, drift))
}

struct StatusParts<'a> {
    policy: &'a FleetPolicy,
    generation: i64,
    intake: IntakePauseState,
    census: Census,
    reservations: &'a [sqlx::postgres::PgRow],
    waiting: Waiting,
    counts: ReservationCounts,
    available_slots: u16,
    blockers: Vec<super::BlockerCount>,
    throughput: super::FleetThroughput,
}

fn build_status(parts: StatusParts<'_>) -> Result<FleetStatusSnapshot, FleetError> {
    let (sol_low_target_max, sol_low_ratio_drift) = sol_low_drift(parts.policy, &parts.counts)?;
    let drift = if parts.census.complete {
        i64::from(parts.census.actual_running) - i64::from(parts.counts.running)
    } else {
        0
    };
    Ok(FleetStatusSnapshot {
        actual_running: parts.census.actual_running,
        observation_complete: parts.census.complete,
        ledger_running: parts.counts.running,
        reserved_slots: parts.counts.reserved_slots,
        parked: parts.waiting.parked,
        drift,
        oldest_queue_age_ms: parts.waiting.oldest_queue_age_ms,
        capacity: parts.policy.global_cap,
        available_slots: parts.available_slots,
        resource_usage: match parts.census.resources {
            Some(resources) => resources,
            None => reservation_resources(parts.reservations)?,
        },
        resource_budget: parts.policy.budgets,
        blockers: parts.blockers,
        running_auto: parts.counts.running_auto,
        running_sol_low: parts.counts.running_sol_low,
        reserved_auto: parts.counts.reserved_auto,
        reserved_sol_low: parts.counts.reserved_sol_low,
        sol_low_target_max,
        sol_low_ratio_drift,
        sol_low_auto_ratio: parts.policy.sol_low_auto_ratio,
        throughput: parts.throughput,
        policy_generation: parts.generation,
        intake: parts.intake,
    })
}

async fn read_state(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    state_table: &str,
) -> Result<sqlx::postgres::PgRow, FleetError> {
    let state = sqlx::query(&format!(
        "SELECT global_cap, sol_low_auto_ratio, budget_builds, budget_gpu_slots, budget_memory_bytes::text AS budget_memory_bytes, budget_disk_bytes::text AS budget_disk_bytes, policy_generation, intake_paused, pause_actor, pause_reason, pause_updated_at_ms, repo_cursor, role_cursor, observed_at_ms, observation_id, observation_complete FROM {state_table} WHERE singleton_id=TRUE"
    ))
    .fetch_one(&mut **tx)
    .await?;
    Ok(state)
}

struct PlanSummary {
    counts: ReservationCounts,
    available_slots: u16,
    blockers: Vec<super::BlockerCount>,
}

fn plan_summary(
    policy: &FleetPolicy,
    reservations: &[sqlx::postgres::PgRow],
    waiting_rows: &[sqlx::postgres::PgRow],
    paused: bool,
    repo_cursor: Option<&str>,
    role_cursor: Option<&str>,
) -> Result<PlanSummary, FleetError> {
    let snapshot =
        build_core_snapshot(reservations, waiting_rows, paused, repo_cursor, role_cursor)?;
    let plan = FleetPlan::build(&snapshot, policy)?;
    let counts = reservation_counts(reservations)?;
    let used_slots = u32::from(counts.running)
        .checked_add(u32::from(counts.reserved_slots))
        .ok_or(FleetError::AccountingOverflow)?;
    let available_slots = policy.remaining_capacity(used_slots)?;
    let blockers = blocker_counts(&plan.decisions)?;
    Ok(PlanSummary {
        counts,
        available_slots,
        blockers,
    })
}

pub async fn summary(
    pool: &PgPool,
    schema_name: &str,
    now_ms: i64,
    window_ms: u64,
) -> Result<FleetStatusSnapshot, FleetError> {
    schema::validate_schema(schema_name)?;
    validate_window(now_ms, window_ms)?;
    let state_table = schema::state_table(schema_name)?;
    let reservations_table = schema::reservations_table(schema_name)?;
    let observations_table = schema::observations_table(schema_name)?;
    let observation_runs_table = schema::observation_runs_table(schema_name)?;
    let waiting_table = schema::waiting_table(schema_name)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let state = read_state(&mut tx, &state_table).await?;
    let policy = read_policy(&state)?;
    let generation: i64 = state.try_get("policy_generation")?;
    if generation < 0 {
        return Err(FleetError::InvalidState);
    }
    let intake = read_intake(&state)?;
    let repo_cursor: Option<String> = state.try_get("repo_cursor")?;
    let role_cursor: Option<String> = state.try_get("role_cursor")?;
    let db_now_ms: i64 = sqlx::query_scalar(&format!("SELECT {}", schema::NOW_MS))
        .fetch_one(&mut *tx)
        .await?;
    let observed_at_ms: i64 = state.try_get("observed_at_ms")?;
    let observation_id: String = state.try_get("observation_id")?;
    let state_observation_complete: bool = state.try_get("observation_complete")?;
    let census = read_census(
        &mut tx,
        &observations_table,
        &observation_runs_table,
        &observation_id,
        observed_at_ms,
        state_observation_complete,
        db_now_ms,
    )
    .await?;
    let reservations = read_reservations(&mut tx, &reservations_table, db_now_ms).await?;
    let waiting = read_waiting(&mut tx, &waiting_table, now_ms, &repo_cursor, &role_cursor).await?;
    let planned = plan_summary(
        &policy,
        &reservations,
        &waiting.rows,
        intake.paused,
        repo_cursor.as_deref(),
        role_cursor.as_deref(),
    )?;
    tx.commit().await?;
    let throughput =
        crate::fleet_metrics::throughput_in_schema(pool, schema_name, now_ms, window_ms).await?;
    build_status(StatusParts {
        policy: &policy,
        generation,
        intake,
        census,
        reservations: &reservations,
        waiting,
        counts: planned.counts,
        available_slots: planned.available_slots,
        blockers: planned.blockers,
        throughput,
    })
}

struct ReservationCounts {
    running: u16,
    reserved_slots: u16,
    running_auto: u16,
    running_sol_low: u16,
    reserved_auto: u16,
    reserved_sol_low: u16,
}

fn reservation_resources(rows: &[sqlx::postgres::PgRow]) -> Result<ResourceCharge, FleetError> {
    let mut total = ResourceCharge::ZERO;
    for row in rows {
        let resources = row_resources(row)?;
        let slots = u16::try_from(row.try_get::<i16, _>("reserved_slots")?)
            .map_err(|_| FleetError::InvalidState)?;
        let charged = if row.try_get::<String, _>("status")? == "reserved" {
            resources
                .checked_mul(slots)
                .ok_or(FleetError::AccountingOverflow)?
        } else {
            resources
        };
        total = total
            .checked_add(charged)
            .ok_or(FleetError::AccountingOverflow)?;
    }
    Ok(total)
}

fn reservation_counts(rows: &[sqlx::postgres::PgRow]) -> Result<ReservationCounts, FleetError> {
    let mut counts = ReservationCounts {
        running: 0,
        reserved_slots: 0,
        running_auto: 0,
        running_sol_low: 0,
        reserved_auto: 0,
        reserved_sol_low: 0,
    };
    for row in rows {
        let status: String = row.try_get("status")?;
        let slots = u16::try_from(row.try_get::<i16, _>("reserved_slots")?)
            .map_err(|_| FleetError::InvalidState)?;
        let tier = parse_model_tier(row.try_get::<String, _>("model_tier")?.as_str())?;
        match status.as_str() {
            "running" => {
                if slots != 1 {
                    return Err(FleetError::InvalidState);
                }
                counts.running = counts
                    .running
                    .checked_add(1)
                    .ok_or(FleetError::AccountingOverflow)?;
                match tier {
                    ModelTier::Auto => {
                        counts.running_auto = counts
                            .running_auto
                            .checked_add(1)
                            .ok_or(FleetError::AccountingOverflow)?
                    }
                    ModelTier::SolLow => {
                        counts.running_sol_low = counts
                            .running_sol_low
                            .checked_add(1)
                            .ok_or(FleetError::AccountingOverflow)?
                    }
                    ModelTier::LocalGpu | ModelTier::Mid | ModelTier::Smart => {}
                }
            }
            "reserved" => {
                counts.reserved_slots = counts
                    .reserved_slots
                    .checked_add(slots)
                    .ok_or(FleetError::AccountingOverflow)?;
                match tier {
                    ModelTier::Auto => {
                        counts.reserved_auto = counts
                            .reserved_auto
                            .checked_add(slots)
                            .ok_or(FleetError::AccountingOverflow)?
                    }
                    ModelTier::SolLow => {
                        counts.reserved_sol_low = counts
                            .reserved_sol_low
                            .checked_add(slots)
                            .ok_or(FleetError::AccountingOverflow)?
                    }
                    ModelTier::LocalGpu | ModelTier::Mid | ModelTier::Smart => {}
                }
            }
            _ => return Err(FleetError::InvalidState),
        }
    }
    Ok(counts)
}

fn push_reservation(
    snapshot: &mut FleetSnapshot,
    row: &sqlx::postgres::PgRow,
) -> Result<(), FleetError> {
    let status: String = row.try_get("status")?;
    let tier = parse_model_tier(row.try_get::<String, _>("model_tier")?.as_str())?;
    let resources = row_resources(row)?;
    let owner = OwnerId::try_new(row.try_get::<String, _>("owner_id")?)?;
    if status == "running" {
        let worker_id: Option<String> = row.try_get("worker_id")?;
        snapshot.running.push(WorkerRecord {
            worker_id: match worker_id {
                Some(worker_id) => worker_id,
                None => return Err(FleetError::InvalidState),
            },
            owner_id: owner,
            repo_id: RepoId::try_new(row.try_get::<String, _>("repo_id")?)?,
            role: Role::try_new(row.try_get::<String, _>("role")?)?,
            model_tier: tier,
            resources,
        });
    } else if status == "reserved" {
        snapshot.reservations.push(ReservationRecord {
            reservation_id: row.try_get("reservation_id")?,
            owner_id: owner,
            reserved_slots: u16::try_from(row.try_get::<i16, _>("reserved_slots")?)
                .map_err(|_| FleetError::InvalidState)?,
            model_tier: tier,
            resources,
        });
    } else {
        return Err(FleetError::InvalidState);
    }
    Ok(())
}

fn build_core_snapshot(
    reservation_rows: &[sqlx::postgres::PgRow],
    waiting_rows: &[sqlx::postgres::PgRow],
    paused: bool,
    repo_cursor: Option<&str>,
    role_cursor: Option<&str>,
) -> Result<FleetSnapshot, FleetError> {
    let mut snapshot = FleetSnapshot::new();
    for row in reservation_rows {
        push_reservation(&mut snapshot, row)?;
    }
    snapshot.intake = if paused {
        IntakeState::Frozen {
            reason: "fleet intake is paused".to_owned(),
            repairs: vec![RepairAction {
                description: "resume fleet intake".to_owned(),
            }],
        }
    } else {
        IntakeState::Open
    };
    snapshot.repo_cursor = repo_cursor.map(RepoId::try_new).transpose()?;
    snapshot.role_cursor = role_cursor.map(Role::try_new).transpose()?;
    for row in waiting_rows {
        let first_seen_ms: i64 = row.try_get("first_seen_ms")?;
        let created_at = u64::try_from(first_seen_ms).map_err(|_| FleetError::InvalidState)?;
        let work_state = match row.try_get::<String, _>("work_state")?.as_str() {
            "ready" => WorkState::Ready,
            "parked" => WorkState::Parked,
            _ => return Err(FleetError::InvalidState),
        };
        snapshot.backlog.push(
            WorkItem::new(
                WorkId::try_new(row.try_get::<String, _>("work_id")?)?,
                OwnerId::try_new(row.try_get::<String, _>("owner_id")?)?,
                RepoId::try_new(row.try_get::<String, _>("repo_id")?)?,
                Role::try_new(row.try_get::<String, _>("role")?)?,
                Timestamp::from_millis(created_at),
                row_resources(row)?,
                parse_model_tier(row.try_get::<String, _>("model_tier")?.as_str())?,
            )
            .with_state(work_state),
        );
    }
    Ok(snapshot)
}

fn row_resources(row: &sqlx::postgres::PgRow) -> Result<ResourceCharge, FleetError> {
    Ok(ResourceCharge {
        builds: u16::try_from(row.try_get::<i32, _>("resource_builds")?)
            .map_err(|_| FleetError::InvalidState)?,
        gpu_slots: u16::try_from(row.try_get::<i32, _>("resource_gpu_slots")?)
            .map_err(|_| FleetError::InvalidState)?,
        memory_bytes: parse_budget(&row.try_get::<String, _>("resource_memory_bytes")?)?,
        disk_bytes: parse_budget(&row.try_get::<String, _>("resource_disk_bytes")?)?,
    })
}

fn read_intake(row: &sqlx::postgres::PgRow) -> Result<IntakePauseState, FleetError> {
    let state = IntakePauseState {
        paused: row.try_get("intake_paused")?,
        actor: row.try_get("pause_actor")?,
        reason: row.try_get("pause_reason")?,
        updated_at_ms: row.try_get("pause_updated_at_ms")?,
    };
    if state.updated_at_ms < 0
        || (state.paused
            && state
                .actor
                .as_deref()
                .is_none_or(|actor| actor.trim().is_empty()))
        || state
            .actor
            .as_deref()
            .is_some_and(|actor| actor.len() > 255 || actor.chars().any(char::is_control))
        || state.reason.as_deref().is_some_and(|reason| {
            reason.trim().is_empty() || reason.len() > 1024 || reason.chars().any(char::is_control)
        })
    {
        return Err(FleetError::InvalidState);
    }
    Ok(state)
}

fn blocker_counts(
    decisions: &[scarlett_core::fleet::WorkDecision],
) -> Result<Vec<super::BlockerCount>, FleetError> {
    let mut blockers: Vec<super::BlockerCount> = Vec::new();
    for decision in decisions {
        if let scarlett_core::fleet::DecisionResult::Blocked(reason) = &decision.result {
            if matches!(reason, BlockReason::NotReady) {
                continue;
            }
            if let Some(blocker) = blockers
                .iter_mut()
                .find(|blocker| blocker.reason == *reason)
            {
                blocker.count = blocker
                    .count
                    .checked_add(1)
                    .ok_or(FleetError::AccountingOverflow)?;
            } else {
                blockers.push(super::BlockerCount {
                    reason: reason.clone(),
                    count: 1,
                });
            }
        }
    }
    blockers.sort_by_key(|blocker| blocker_order(&blocker.reason));
    Ok(blockers)
}

fn blocker_order(reason: &BlockReason) -> u8 {
    match reason {
        BlockReason::IntakeFrozen => 0,
        BlockReason::NotReady => 1,
        BlockReason::DuplicateOwner => 2,
        BlockReason::DuplicateWork => 3,
        BlockReason::Capacity => 4,
        BlockReason::ResourceBudget => 5,
        BlockReason::SolLowRatio => 6,
        BlockReason::UnsupportedModel => 7,
    }
}

fn parse_budget(value: &str) -> Result<u64, FleetError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(FleetError::InvalidState);
    }
    value.parse().map_err(|_| FleetError::InvalidState)
}

fn nonnegative_u64(value: i64) -> Result<u64, FleetError> {
    u64::try_from(value).map_err(|_| FleetError::InvalidState)
}

fn validate_window(now_ms: i64, window_ms: u64) -> Result<(), FleetError> {
    if now_ms < 0 || window_ms == 0 {
        return Err(crate::fleet_metrics::FleetMetricsError::InvalidWindow.into());
    }
    let window = i64::try_from(window_ms)
        .map_err(|_| crate::fleet_metrics::FleetMetricsError::InvalidWindow)?;
    now_ms
        .checked_sub(window)
        .ok_or(crate::fleet_metrics::FleetMetricsError::InvalidWindow)?;
    Ok(())
}
