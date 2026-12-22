use super::{AdmissionState, QueueAdmissionError, RedactedAdmission};
use serde_json::Value;
use sqlx::{Postgres, Row, postgres::PgRow};

macro_rules! now_ms {
    () => {
        "(EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint"
    };
}

macro_rules! record_columns {
    () => { "admission_id, thread_id, resource_id, seq, state, payload, retry_key, generation, attempt_owner, effect_token, lease_expires_at, effect_lease_expires_at, created_at, updated_at, effect_started_at, settled_at, outcome_detail, settlement_fingerprint" };
}

macro_rules! projection_columns {
    () => { "admission_id, thread_id, resource_id, seq, state, retry_key, generation, lease_expires_at, effect_lease_expires_at, created_at, updated_at, effect_started_at, settled_at, outcome_detail" };
}

pub(crate) const LOCK_THREAD: &str =
    r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1 FOR UPDATE"#;

pub(crate) const LOCK_THREAD_SHARE: &str =
    r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1 FOR SHARE"#;

pub(crate) const LOCK_ADMISSION: &str = concat!(
    "SELECT ",
    record_columns!(),
    " FROM scarlett_agent_turn_admissions WHERE thread_id = $1 AND admission_id = $2 FOR UPDATE"
);

pub(crate) const LOCK_ADMISSION_SHARE: &str = concat!(
    "SELECT ",
    projection_columns!(),
    " FROM scarlett_agent_turn_admissions WHERE thread_id = $1 AND admission_id = $2 FOR SHARE"
);

pub(crate) const HEAD_ADMISSION: &str = concat!(
    "SELECT ",
    record_columns!(),
    " FROM scarlett_agent_turn_admissions WHERE thread_id = $1 AND state IN ('queued','reserved','effect_started','outcome_unknown') ORDER BY seq ASC LIMIT 1 FOR UPDATE"
);

pub(crate) const RETRY_LOOKUP: &str = concat!(
    "SELECT ",
    record_columns!(),
    ", payload = $3 AS payload_matches FROM scarlett_agent_turn_admissions WHERE thread_id = $1 AND retry_key = $2 FOR UPDATE"
);

pub(crate) const DEPTH_COUNT: &str = "SELECT count(*) FROM scarlett_agent_turn_admissions WHERE thread_id = $1 AND state IN ('queued','reserved','effect_started','outcome_unknown')";

pub(crate) const MAX_SEQ: &str =
    "SELECT coalesce(max(seq), 0) FROM scarlett_agent_turn_admissions WHERE thread_id = $1";

pub(crate) const INSERT_ADMISSION: &str = concat!(
    "INSERT INTO scarlett_agent_turn_admissions (thread_id, resource_id, seq, state, payload, retry_key, created_at, updated_at) VALUES ($1, $2, $3, 'queued', $4, $5, ",
    now_ms!(),
    ", ",
    now_ms!(),
    ") RETURNING ",
    record_columns!()
);

pub(crate) const RESERVE_HEAD: &str = concat!(
    "UPDATE scarlett_agent_turn_admissions SET state = 'reserved', generation = generation + 1, attempt_owner = $2, lease_expires_at = ",
    now_ms!(),
    " + $3, updated_at = ",
    now_ms!(),
    " WHERE thread_id = $1 AND admission_id = $4 AND state = 'queued' RETURNING ",
    record_columns!()
);

pub(crate) const RECLAIM_RESERVED: &str = concat!(
    "UPDATE scarlett_agent_turn_admissions SET generation = generation + 1, attempt_owner = $2, lease_expires_at = ",
    now_ms!(),
    " + $3, updated_at = ",
    now_ms!(),
    " WHERE thread_id = $1 AND admission_id = $4 AND state = 'reserved' AND lease_expires_at <= ",
    now_ms!(),
    " RETURNING ",
    record_columns!()
);

pub(crate) const MARKER_EFFECT: &str = concat!(
    "UPDATE scarlett_agent_turn_admissions SET state = 'effect_started', effect_token = gen_random_uuid()::text, effect_started_at = ",
    now_ms!(),
    ", effect_lease_expires_at = ",
    now_ms!(),
    " + $2, updated_at = ",
    now_ms!(),
    " WHERE thread_id = $1 AND admission_id = $3 AND state = 'reserved' AND generation = $4 AND attempt_owner = $5 AND lease_expires_at > ",
    now_ms!(),
    " RETURNING ",
    record_columns!()
);

pub(crate) const CONVERT_EXPIRED_EFFECT: &str = concat!(
    "UPDATE scarlett_agent_turn_admissions SET state = 'outcome_unknown', updated_at = ",
    now_ms!(),
    " WHERE thread_id = $1 AND admission_id = $2 AND state = 'effect_started' AND effect_lease_expires_at <= ",
    now_ms!(),
    " RETURNING ",
    record_columns!()
);

/// The guarded first settlement write: one materialized database-clock tick
/// feeds settled_at, updated_at, and the live-deadline predicate, so expiry is
/// a hard cutoff evaluated at the update itself, after the locks are held.
pub(crate) const SETTLE_ADMISSION: &str = concat!(
    "WITH tick AS MATERIALIZED (SELECT ",
    now_ms!(),
    " AS ms) UPDATE scarlett_agent_turn_admissions SET state = $2, outcome_detail = $3::jsonb, settlement_fingerprint = $4, settled_at = tick.ms, updated_at = tick.ms FROM tick ",
    "WHERE thread_id = $1 AND admission_id = $5 AND state = 'effect_started' AND effect_token = $6 AND generation = $7 AND attempt_owner = $8 AND effect_lease_expires_at > tick.ms ",
    "RETURNING admission_id, state"
);

/// Terminal replay lookup: detail equality is decided by PostgreSQL jsonb,
/// never by Rust serialization or key order. The row is already locked FOR
/// UPDATE by LOCK_ADMISSION in the same transaction.
pub(crate) const TERMINAL_REPLAY: &str = concat!(
    "SELECT COALESCE(outcome_detail = $2::jsonb, false) AS detail_matches ",
    "FROM scarlett_agent_turn_admissions WHERE thread_id = $1 AND admission_id = $3"
);

pub(crate) const LIST_ADMISSIONS: &str = concat!(
    "SELECT ",
    projection_columns!(),
    " FROM scarlett_agent_turn_admissions WHERE thread_id = $1 AND seq > $2 ORDER BY seq ASC LIMIT $3"
);

pub(crate) const NOW_SCALAR: &str = concat!("SELECT ", now_ms!());

#[derive(Clone, Debug)]
pub(crate) struct FullRow {
    pub admission_id: String,
    pub thread_id: String,
    pub resource_id: String,
    pub seq: i64,
    pub state: AdmissionState,
    pub payload: Value,
    pub retry_key: Option<String>,
    pub generation: i64,
    pub attempt_owner: Option<String>,
    pub effect_token: Option<String>,
    pub lease_expires_at: Option<i64>,
    pub effect_lease_expires_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub effect_started_at: Option<i64>,
    pub settled_at: Option<i64>,
    pub outcome_detail: Option<Value>,
    pub settlement_fingerprint: Option<Vec<u8>>,
}

fn field<T>(row: &PgRow, column: &'static str) -> Result<T, QueueAdmissionError>
where
    T: for<'r> sqlx::Decode<'r, Postgres> + sqlx::Type<Postgres>,
{
    row.try_get(column)
        .map_err(|source| QueueAdmissionError::Sql {
            operation: "decode_admission",
            source,
        })
}

pub(crate) fn decode_projection(row: &PgRow) -> Result<RedactedAdmission, QueueAdmissionError> {
    let state: String = field(row, "state")?;
    let detail: Option<sqlx::types::Json<Value>> = field(row, "outcome_detail")?;
    Ok(RedactedAdmission {
        admission_id: field(row, "admission_id")?,
        thread_id: field(row, "thread_id")?,
        resource_id: field(row, "resource_id")?,
        seq: field(row, "seq")?,
        state: AdmissionState::from_db(&state)?,
        generation: field(row, "generation")?,
        retry_key: field(row, "retry_key")?,
        lease_expires_at: field(row, "lease_expires_at")?,
        effect_lease_expires_at: field(row, "effect_lease_expires_at")?,
        created_at: field(row, "created_at")?,
        updated_at: field(row, "updated_at")?,
        effect_started_at: field(row, "effect_started_at")?,
        settled_at: field(row, "settled_at")?,
        outcome_detail: detail.map(|detail| detail.0),
    })
}

pub(crate) fn decode_full(row: &PgRow) -> Result<FullRow, QueueAdmissionError> {
    let state_raw: String = field(row, "state")?;
    let payload: sqlx::types::Json<Value> = field(row, "payload")?;
    let outcome_detail: Option<sqlx::types::Json<Value>> = field(row, "outcome_detail")?;
    Ok(FullRow {
        admission_id: field(row, "admission_id")?,
        thread_id: field(row, "thread_id")?,
        resource_id: field(row, "resource_id")?,
        seq: field(row, "seq")?,
        state: AdmissionState::from_db(&state_raw)?,
        payload: payload.0,
        retry_key: field(row, "retry_key")?,
        generation: field(row, "generation")?,
        attempt_owner: field(row, "attempt_owner")?,
        effect_token: field(row, "effect_token")?,
        lease_expires_at: field(row, "lease_expires_at")?,
        effect_lease_expires_at: field(row, "effect_lease_expires_at")?,
        created_at: field(row, "created_at")?,
        updated_at: field(row, "updated_at")?,
        effect_started_at: field(row, "effect_started_at")?,
        settled_at: field(row, "settled_at")?,
        outcome_detail: outcome_detail.map(|detail| detail.0),
        settlement_fingerprint: field(row, "settlement_fingerprint")?,
    })
}

pub(crate) fn redact(full: &FullRow) -> RedactedAdmission {
    RedactedAdmission {
        admission_id: full.admission_id.clone(),
        thread_id: full.thread_id.clone(),
        resource_id: full.resource_id.clone(),
        seq: full.seq,
        state: full.state,
        generation: full.generation,
        retry_key: full.retry_key.clone(),
        lease_expires_at: full.lease_expires_at,
        effect_lease_expires_at: full.effect_lease_expires_at,
        created_at: full.created_at,
        updated_at: full.updated_at,
        effect_started_at: full.effect_started_at,
        settled_at: full.settled_at,
        outcome_detail: full.outcome_detail.clone(),
    }
}
