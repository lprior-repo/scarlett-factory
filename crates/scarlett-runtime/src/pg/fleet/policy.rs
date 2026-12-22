use scarlett_core::fleet::{FleetPolicy, ResourceBudget};
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::model::{FleetError, FleetPolicyRecord, IntakePauseState};
use super::schema::{self, lock_fleet_state};

const POLICY_COLUMNS: &str = "global_cap, sol_low_auto_ratio, budget_builds, budget_gpu_slots, budget_memory_bytes::text AS budget_memory_bytes, budget_disk_bytes::text AS budget_disk_bytes, policy_generation, updated_by, policy_change_reason, updated_at_ms";

pub async fn policy(pool: &PgPool, schema_name: &str) -> Result<FleetPolicyRecord, FleetError> {
    schema::validate_schema(schema_name)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let record = read_policy(&mut tx, schema_name).await?;
    tx.commit().await?;
    Ok(record)
}

pub async fn set_policy(
    pool: &PgPool,
    schema_name: &str,
    expected_generation: i64,
    policy: FleetPolicy,
    actor: &str,
    reason: &str,
) -> Result<FleetPolicyRecord, FleetError> {
    schema::validate_schema(schema_name)?;
    validate_actor(actor)?;
    validate_required_reason(reason)?;
    if expected_generation < 0 {
        return Err(FleetError::InvalidRequest);
    }
    let policy = validate_policy(policy)?;
    let state = schema::state_table(schema_name)?;
    let next_generation = expected_generation
        .checked_add(1)
        .ok_or(FleetError::InvalidRequest)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let update_sql = format!(
        "UPDATE {state} SET global_cap=$1, sol_low_auto_ratio=$2, budget_builds=$3, budget_gpu_slots=$4, budget_memory_bytes=$5::text::numeric, budget_disk_bytes=$6::text::numeric, policy_generation=policy_generation+1, updated_by=$7, policy_change_reason=$8, updated_at_ms={} WHERE singleton_id=TRUE AND policy_generation=$9 RETURNING {POLICY_COLUMNS}",
        schema::NOW_MS,
    );
    let row = sqlx::query(&update_sql)
        .bind(i16::try_from(policy.global_cap).map_err(|_| FleetError::InvalidRequest)?)
        .bind(i16::try_from(policy.sol_low_auto_ratio).map_err(|_| FleetError::InvalidRequest)?)
        .bind(i32::from(policy.budgets.builds))
        .bind(i32::from(policy.budgets.gpu_slots))
        .bind(policy.budgets.memory_bytes.to_string())
        .bind(policy.budgets.disk_bytes.to_string())
        .bind(actor)
        .bind(reason)
        .bind(expected_generation)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(FleetError::StalePolicy)?;
    let record = policy_record(&row)?;
    if record.generation != next_generation {
        return Err(FleetError::InvalidState);
    }
    tx.commit().await?;
    Ok(record)
}

pub async fn set_intake_paused(
    pool: &PgPool,
    schema_name: &str,
    paused: bool,
    actor: &str,
    reason: Option<&str>,
) -> Result<IntakePauseState, FleetError> {
    schema::validate_schema(schema_name)?;
    validate_actor(actor)?;
    let reason = validate_reason(reason)?;
    let state = schema::state_table(schema_name)?;
    let update_sql = format!(
        "UPDATE {state} SET intake_paused=$1, pause_actor=$2, pause_reason=$3, pause_updated_at_ms={} WHERE singleton_id=TRUE RETURNING intake_paused, pause_actor, pause_reason, pause_updated_at_ms",
        schema::NOW_MS,
    );
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let row = sqlx::query(&update_sql)
        .bind(paused)
        .bind(actor)
        .bind(reason)
        .fetch_one(&mut *tx)
        .await?;
    let state = intake_pause_state(&row)?;
    tx.commit().await?;
    Ok(state)
}

pub async fn intake_pause(
    pool: &PgPool,
    schema_name: &str,
) -> Result<IntakePauseState, FleetError> {
    schema::validate_schema(schema_name)?;
    let state = schema::state_table(schema_name)?;
    let mut tx = pool.begin().await?;
    lock_fleet_state(&mut tx, schema_name).await?;
    let row = sqlx::query(&format!(
        "SELECT intake_paused, pause_actor, pause_reason, pause_updated_at_ms FROM {state} WHERE singleton_id=TRUE"
    ))
    .fetch_one(&mut *tx)
    .await?;
    let state = intake_pause_state(&row)?;
    tx.commit().await?;
    Ok(state)
}

async fn read_policy(
    tx: &mut Transaction<'_, Postgres>,
    schema_name: &str,
) -> Result<FleetPolicyRecord, FleetError> {
    let state = schema::state_table(schema_name)?;
    let row = sqlx::query(&format!(
        "SELECT {POLICY_COLUMNS} FROM {state} WHERE singleton_id=TRUE"
    ))
    .fetch_one(&mut **tx)
    .await?;
    policy_record(&row)
}

fn policy_record(row: &sqlx::postgres::PgRow) -> Result<FleetPolicyRecord, FleetError> {
    let memory_bytes = parse_u64_budget(row.try_get("budget_memory_bytes")?)?;
    let disk_bytes = parse_u64_budget(row.try_get("budget_disk_bytes")?)?;
    let policy = FleetPolicy::new(
        u16::try_from(row.try_get::<i16, _>("global_cap")?)
            .map_err(|_| FleetError::InvalidState)?,
        u16::try_from(row.try_get::<i16, _>("sol_low_auto_ratio")?)
            .map_err(|_| FleetError::InvalidState)?,
        ResourceBudget {
            builds: u16::try_from(row.try_get::<i32, _>("budget_builds")?)
                .map_err(|_| FleetError::InvalidState)?,
            gpu_slots: u16::try_from(row.try_get::<i32, _>("budget_gpu_slots")?)
                .map_err(|_| FleetError::InvalidState)?,
            memory_bytes,
            disk_bytes,
        },
    )
    .map_err(|_| FleetError::InvalidState)?;
    let record = FleetPolicyRecord {
        policy,
        generation: row.try_get("policy_generation")?,
        updated_by: row.try_get("updated_by")?,
        reason: row.try_get("policy_change_reason")?,
        updated_at_ms: row.try_get("updated_at_ms")?,
    };
    if record.generation < 0
        || record.updated_at_ms < 0
        || record.updated_by.trim().is_empty()
        || record.reason.trim().is_empty()
        || record.reason.len() > 1024
        || record.reason.chars().any(char::is_control)
    {
        return Err(FleetError::InvalidState);
    }
    Ok(record)
}

fn parse_u64_budget(value: String) -> Result<u64, FleetError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(FleetError::InvalidState);
    }
    value.parse().map_err(|_| FleetError::InvalidState)
}

fn intake_pause_state(row: &sqlx::postgres::PgRow) -> Result<IntakePauseState, FleetError> {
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

fn validate_policy(policy: FleetPolicy) -> Result<FleetPolicy, FleetError> {
    Ok(FleetPolicy::new(
        policy.global_cap,
        policy.sol_low_auto_ratio,
        policy.budgets,
    )?)
}

fn validate_actor(actor: &str) -> Result<(), FleetError> {
    if actor.trim().is_empty() || actor.len() > 255 || actor.chars().any(char::is_control) {
        return Err(FleetError::InvalidRequest);
    }
    Ok(())
}

fn validate_required_reason(reason: &str) -> Result<(), FleetError> {
    if reason.trim().is_empty() || reason.len() > 1024 || reason.chars().any(char::is_control) {
        return Err(FleetError::InvalidRequest);
    }
    Ok(())
}

fn validate_reason(reason: Option<&str>) -> Result<Option<&str>, FleetError> {
    match reason {
        Some(value)
            if value.trim().is_empty()
                || value.len() > 1024
                || value.chars().any(char::is_control) =>
        {
            Err(FleetError::InvalidRequest)
        }
        value => Ok(value),
    }
}
