use scarlett_core::fleet::FleetPolicy;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use super::FleetError;

pub const NOW_MS: &str = "(EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint";
const STATE: &str = "fleet_state";
const RESERVATIONS: &str = "scarlett_fleet_reservations";
const OBSERVATIONS: &str = "scarlett_fleet_observations";
const OBSERVATION_RUNS: &str = "scarlett_fleet_observation_runs";
const HEARTBEATS: &str = "scarlett_fleet_worker_heartbeats";
const WAITING: &str = "scarlett_fleet_waiting";
const EVENTS: &str = "fleet_metric_events";
const ROLLUPS: &str = "scarlett_fleet_metric_rollups";

pub(crate) fn validate_schema(schema: &str) -> Result<(), FleetError> {
    let mut bytes = schema.bytes();
    let Some(first) = bytes.next() else {
        return Err(FleetError::InvalidSchema);
    };
    if !(first.is_ascii_alphabetic() || first == b'_')
        || schema.len() > 63
        || !bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(FleetError::InvalidSchema);
    }
    Ok(())
}

pub(crate) fn fleet_table(schema: &str, table: &str) -> Result<String, FleetError> {
    validate_schema(schema)?;
    if table.is_empty()
        || table.len() > 63
        || !table
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        || !table.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
    {
        return Err(FleetError::InvalidSchema);
    }
    Ok(format!("\"{schema}\".\"{table}\""))
}

pub async fn ensure_public_fleet_schema(
    pool: &PgPool,
    initial_policy: FleetPolicy,
) -> Result<(), FleetError> {
    ensure_fleet_schema_in(pool, "public", initial_policy).await
}

struct FleetTables {
    state: String,
    reservations: String,
    observations: String,
    observation_runs: String,
    heartbeats: String,
    waiting: String,
    events: String,
    rollups: String,
}

impl FleetTables {
    fn in_schema(schema: &str) -> Result<Self, FleetError> {
        Ok(Self {
            state: fleet_table(schema, STATE)?,
            reservations: fleet_table(schema, RESERVATIONS)?,
            observations: fleet_table(schema, OBSERVATIONS)?,
            observation_runs: fleet_table(schema, OBSERVATION_RUNS)?,
            heartbeats: fleet_table(schema, HEARTBEATS)?,
            waiting: fleet_table(schema, WAITING)?,
            events: fleet_table(schema, EVENTS)?,
            rollups: fleet_table(schema, ROLLUPS)?,
        })
    }
}

pub async fn ensure_fleet_schema_in(
    pool: &PgPool,
    schema: &str,
    initial_policy: FleetPolicy,
) -> Result<(), FleetError> {
    validate_schema(schema)?;
    let tables = FleetTables::in_schema(schema)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("scarlett:fleet:schema:{schema}"))
        .execute(&mut *tx)
        .await?;
    create_state_table(&mut tx, &tables.state).await?;
    create_reservation_tables(&mut tx, &tables.reservations).await?;
    create_observation_tables(&mut tx, &tables).await?;
    create_work_tables(&mut tx, &tables).await?;
    verify_initial_policy(&mut tx, &tables.state, initial_policy).await?;
    tx.commit().await?;
    Ok(())
}

async fn create_state_table(tx: &mut PgConnection, state: &str) -> Result<(), FleetError> {
    sqlx::query(&format!("CREATE TABLE IF NOT EXISTS {state} (singleton_id BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK(singleton_id), global_cap SMALLINT NOT NULL, sol_low_auto_ratio SMALLINT NOT NULL, budget_builds INTEGER NOT NULL, budget_gpu_slots INTEGER NOT NULL, budget_memory_bytes NUMERIC(20,0) NOT NULL, budget_disk_bytes NUMERIC(20,0) NOT NULL, policy_generation BIGINT NOT NULL, updated_by TEXT NOT NULL, policy_change_reason TEXT NOT NULL, updated_at_ms BIGINT NOT NULL, intake_paused BOOLEAN NOT NULL DEFAULT FALSE, pause_actor TEXT, pause_reason TEXT, pause_updated_at_ms BIGINT NOT NULL DEFAULT 0, repo_cursor TEXT, role_cursor TEXT, observed_at_ms BIGINT NOT NULL DEFAULT 0, observation_id TEXT NOT NULL DEFAULT '', observation_complete BOOLEAN NOT NULL DEFAULT FALSE, heartbeat_observed_at_ms BIGINT NOT NULL DEFAULT 0)"))
        .execute(&mut *tx)
        .await?;
    for migration in [
        format!(
            "ALTER TABLE {state} ADD COLUMN IF NOT EXISTS policy_change_reason TEXT NOT NULL DEFAULT 'bootstrap'"
        ),
        format!(
            "ALTER TABLE {state} ADD COLUMN IF NOT EXISTS observation_complete BOOLEAN NOT NULL DEFAULT FALSE"
        ),
        format!(
            "ALTER TABLE {state} ADD COLUMN IF NOT EXISTS observation_id TEXT NOT NULL DEFAULT ''"
        ),
        format!(
            "ALTER TABLE {state} ADD COLUMN IF NOT EXISTS observed_at_ms BIGINT NOT NULL DEFAULT 0"
        ),
        format!(
            "ALTER TABLE {state} ADD COLUMN IF NOT EXISTS heartbeat_observed_at_ms BIGINT NOT NULL DEFAULT 0"
        ),
    ] {
        sqlx::query(&migration).execute(&mut *tx).await?;
    }
    Ok(())
}

async fn create_reservation_tables(
    tx: &mut PgConnection,
    reservations: &str,
) -> Result<(), FleetError> {
    sqlx::query(&format!("CREATE TABLE IF NOT EXISTS {reservations} (reservation_id TEXT PRIMARY KEY, generation BIGINT NOT NULL, work_id TEXT NOT NULL, owner_id TEXT NOT NULL, repo_id TEXT NOT NULL, role TEXT NOT NULL, provider TEXT NOT NULL, model TEXT NOT NULL, effort TEXT, model_tier TEXT NOT NULL, resource_builds INTEGER NOT NULL, resource_gpu_slots INTEGER NOT NULL, resource_memory_bytes NUMERIC(20,0) NOT NULL, resource_disk_bytes NUMERIC(20,0) NOT NULL, reserved_slots SMALLINT NOT NULL, status TEXT NOT NULL, lease_expires_at_ms BIGINT NOT NULL, created_at_ms BIGINT NOT NULL, updated_at_ms BIGINT NOT NULL, started_at_ms BIGINT, ended_at_ms BIGINT, worker_id TEXT, provider_run_id TEXT, outcome TEXT, released_by TEXT, release_reason TEXT)"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("ALTER TABLE {reservations} ADD COLUMN IF NOT EXISTS project_id TEXT, ADD COLUMN IF NOT EXISTS released_by TEXT, ADD COLUMN IF NOT EXISTS release_reason TEXT"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("CREATE UNIQUE INDEX IF NOT EXISTS scarlett_fleet_active_work_idx ON {reservations}(work_id) WHERE status IN ('reserved','running')"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("CREATE UNIQUE INDEX IF NOT EXISTS scarlett_fleet_active_owner_idx ON {reservations}(owner_id) WHERE status IN ('reserved','running')"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("CREATE INDEX IF NOT EXISTS scarlett_fleet_status_expiry_idx ON {reservations}(status,lease_expires_at_ms)"))
        .execute(&mut *tx)
        .await?;
    Ok(())
}

async fn create_observation_tables(
    tx: &mut PgConnection,
    tables: &FleetTables,
) -> Result<(), FleetError> {
    let observation_runs = &tables.observation_runs;
    let observations = &tables.observations;
    let heartbeats = &tables.heartbeats;
    sqlx::query(&format!("CREATE TABLE IF NOT EXISTS {observation_runs} (observation_id TEXT PRIMARY KEY, observed_at_ms BIGINT NOT NULL, complete BOOLEAN NOT NULL)"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("CREATE INDEX IF NOT EXISTS scarlett_fleet_observation_runs_time_idx ON {observation_runs}(observed_at_ms DESC,observation_id)"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("CREATE TABLE IF NOT EXISTS {observations} (observation_id TEXT NOT NULL, observed_at_ms BIGINT NOT NULL, complete BOOLEAN NOT NULL, worker_id TEXT NOT NULL, provider_run_id TEXT, work_id TEXT, owner_id TEXT NOT NULL, repo_id TEXT NOT NULL, role TEXT NOT NULL, model_tier TEXT NOT NULL, resource_builds INTEGER NOT NULL, resource_gpu_slots INTEGER NOT NULL, resource_memory_bytes NUMERIC(20,0) NOT NULL, resource_disk_bytes NUMERIC(20,0) NOT NULL, PRIMARY KEY(observation_id,worker_id))"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("CREATE TABLE IF NOT EXISTS {heartbeats} (reservation_id TEXT NOT NULL, generation BIGINT NOT NULL, worker_id TEXT NOT NULL, owner_id TEXT NOT NULL, provider_run_id TEXT NOT NULL, heartbeat_at_ms BIGINT NOT NULL, lease_expires_at_ms BIGINT NOT NULL, PRIMARY KEY(reservation_id,generation))"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("CREATE INDEX IF NOT EXISTS scarlett_fleet_heartbeat_expiry_idx ON {heartbeats}(lease_expires_at_ms)"))
        .execute(&mut *tx)
        .await?;
    Ok(())
}

async fn create_work_tables(tx: &mut PgConnection, tables: &FleetTables) -> Result<(), FleetError> {
    let waiting = &tables.waiting;
    let events = &tables.events;
    let rollups = &tables.rollups;
    sqlx::query(&format!("CREATE TABLE IF NOT EXISTS {waiting} (work_id TEXT PRIMARY KEY, reservation_id TEXT NOT NULL, owner_id TEXT NOT NULL, repo_id TEXT NOT NULL, role TEXT NOT NULL, provider TEXT NOT NULL, model TEXT NOT NULL, effort TEXT, model_tier TEXT NOT NULL, resource_builds INTEGER NOT NULL, resource_gpu_slots INTEGER NOT NULL, resource_memory_bytes NUMERIC(20,0) NOT NULL, resource_disk_bytes NUMERIC(20,0) NOT NULL, reserved_slots SMALLINT NOT NULL, first_seen_ms BIGINT NOT NULL, last_seen_ms BIGINT NOT NULL, expires_at_ms BIGINT NOT NULL, work_state TEXT NOT NULL DEFAULT 'ready')"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("ALTER TABLE {waiting} ADD COLUMN IF NOT EXISTS project_id TEXT"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("CREATE INDEX IF NOT EXISTS scarlett_fleet_waiting_order_idx ON {waiting}(first_seen_ms,role,repo_id,work_id)"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("CREATE TABLE IF NOT EXISTS {events} (event_id TEXT PRIMARY KEY, reservation_id TEXT NOT NULL, generation BIGINT NOT NULL, kind TEXT NOT NULL, occurred_at_ms BIGINT NOT NULL, model_tier TEXT NOT NULL, owner_id TEXT NOT NULL, worker_id TEXT, outcome TEXT)"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!(
        "CREATE INDEX IF NOT EXISTS scarlett_fleet_events_time_idx ON {events}(occurred_at_ms,kind)"
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&format!("CREATE TABLE IF NOT EXISTS {rollups} (bucket_start_ms BIGINT NOT NULL, kind TEXT NOT NULL, outcome TEXT NOT NULL DEFAULT '', model_tier TEXT NOT NULL, event_count BIGINT NOT NULL, PRIMARY KEY(bucket_start_ms,kind,outcome,model_tier))"))
        .execute(&mut *tx)
        .await?;
    Ok(())
}

async fn verify_initial_policy(
    tx: &mut PgConnection,
    state: &str,
    initial_policy: FleetPolicy,
) -> Result<(), FleetError> {
    let now_sql = NOW_MS;
    sqlx::query(&format!("INSERT INTO {state}(singleton_id,global_cap,sol_low_auto_ratio,budget_builds,budget_gpu_slots,budget_memory_bytes,budget_disk_bytes,policy_generation,updated_by,policy_change_reason,updated_at_ms,intake_paused,pause_updated_at_ms) VALUES(TRUE,$1,$2,$3,$4,$5::text::numeric,$6::text::numeric,0,'bootstrap','bootstrap',{now_sql},FALSE,{now_sql}) ON CONFLICT(singleton_id) DO NOTHING"))
        .bind(i16::try_from(initial_policy.global_cap).map_err(|_| FleetError::InvalidRequest)?)
        .bind(i16::try_from(initial_policy.sol_low_auto_ratio).map_err(|_| FleetError::InvalidRequest)?)
        .bind(i32::from(initial_policy.budgets.builds))
        .bind(i32::from(initial_policy.budgets.gpu_slots))
        .bind(initial_policy.budgets.memory_bytes.to_string())
        .bind(initial_policy.budgets.disk_bytes.to_string())
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query(&format!("SELECT global_cap, sol_low_auto_ratio, budget_builds, budget_gpu_slots, budget_memory_bytes::text AS budget_memory_bytes, budget_disk_bytes::text AS budget_disk_bytes FROM {state} WHERE singleton_id=TRUE"))
        .fetch_one(&mut *tx)
        .await?;
    use sqlx::Row;
    let memory_bytes: String = row.try_get("budget_memory_bytes")?;
    let disk_bytes: String = row.try_get("budget_disk_bytes")?;
    let stored = crate::pg::fleet::model::policy_from_values(
        row.try_get("global_cap")?,
        row.try_get("sol_low_auto_ratio")?,
        row.try_get("budget_builds")?,
        row.try_get("budget_gpu_slots")?,
        memory_bytes.parse().map_err(|_| FleetError::InvalidState)?,
        disk_bytes.parse().map_err(|_| FleetError::InvalidState)?,
    )?;
    if stored != initial_policy {
        return Err(FleetError::PolicyMismatch);
    }
    Ok(())
}

pub(crate) async fn lock_fleet_state(
    tx: &mut Transaction<'_, Postgres>,
    schema: &str,
) -> Result<(), sqlx::Error> {
    let state =
        fleet_table(schema, STATE).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    sqlx::query(&format!(
        "SELECT singleton_id FROM {state} WHERE singleton_id=TRUE FOR UPDATE"
    ))
    .fetch_one(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) fn state_table(schema: &str) -> Result<String, FleetError> {
    fleet_table(schema, STATE)
}
pub(crate) fn reservations_table(schema: &str) -> Result<String, FleetError> {
    fleet_table(schema, RESERVATIONS)
}
pub(crate) fn observations_table(schema: &str) -> Result<String, FleetError> {
    fleet_table(schema, OBSERVATIONS)
}
pub(crate) fn observation_runs_table(schema: &str) -> Result<String, FleetError> {
    fleet_table(schema, OBSERVATION_RUNS)
}
pub(crate) fn heartbeat_table(schema: &str) -> Result<String, FleetError> {
    fleet_table(schema, HEARTBEATS)
}
pub(crate) fn waiting_table(schema: &str) -> Result<String, FleetError> {
    fleet_table(schema, WAITING)
}
