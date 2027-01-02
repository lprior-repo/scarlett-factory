use super::memory_api::MemoryScope;
use crate::memory::om::record::ObservationalMemoryRecord;
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow};
use thiserror::Error;

use crate::pg::om_record::{
    GENERATION_ORDER, OM_TABLE, OmRecordError, SELECT_RECORD, lock_lookup_key, lookup_key,
    record_from_row,
};

const MAX_HEAD_HOPS: usize = 3;

pub trait OmClock: Send + Sync {
    fn now_ms(&self) -> i64;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl OmClock for SystemClock {
    fn now_ms(&self) -> i64 {
        crate::runtime_time::unix_epoch_millis()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FixedClock(pub i64);

impl OmClock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

#[derive(Debug, Error)]
pub enum OmLifecycleError {
    #[error("PostgreSQL query failed for observational memory")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Record(#[from] OmRecordError),
    #[error("Observational memory record not found: {id}")]
    NotFound { id: String },
    #[error("Observational memory record {id} is superseded but no live head was found")]
    NoLiveHead { id: String },
    #[error("Failed to retire observational memory record {id}")]
    RetireFailed { id: String },
    #[error(
        "Observational memory record {id} was superseded by a newer generation; observations were not written"
    )]
    Superseded { id: String },
    #[error(
        "Observational memory record {id} changed since the observations were composed; observations were not written"
    )]
    Changed { id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    Applied,
    Retired,
    Conflict,
}

pub(crate) fn js_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

#[derive(Clone, Copy, Debug)]
pub struct CommitInput<'a> {
    pub id: &'a str,
    pub observations: &'a str,
    pub token_count: f64,
    pub last_observed_at_ms: i64,
    pub expected_active_observations: Option<&'a str>,
    pub observed_message_ids: Option<&'a Value>,
}

#[derive(Clone, Copy, Debug)]
pub struct ReflectionInput<'a> {
    pub current_record: &'a ObservationalMemoryRecord,
    pub reflection: &'a str,
    pub token_count: i64,
    pub new_record_id: &'a str,
}

#[derive(Clone, Debug)]
pub(crate) struct LockedRow {
    id: String,
    lookup_key: String,
    pub(crate) superseded_by: Option<String>,
    active_observations: String,
    observation_token_count: i64,
    pub(crate) last_observed_at_ms: Option<i64>,
}

const LOCKED_COLUMNS: &str = r#"id, "lookupKey", "supersededBy", "activeObservations",
    "observationTokenCount",
    FLOOR(EXTRACT(EPOCH FROM "lastObservedAtZ") * 1000)::bigint AS last_observed_at_ms"#;

fn locked_row_from(row: &PgRow) -> Result<LockedRow, sqlx::Error> {
    Ok(LockedRow {
        id: row.try_get("id")?,
        lookup_key: row.try_get("lookupKey")?,
        superseded_by: row.try_get("supersededBy")?,
        active_observations: row.try_get("activeObservations")?,
        observation_token_count: i64::from(row.try_get::<i32, _>("observationTokenCount")?),
        last_observed_at_ms: row.try_get("last_observed_at_ms")?,
    })
}

pub(crate) fn naive_ts(param: usize) -> String {
    format!("('1970-01-01 00:00:00'::timestamp + (${param}::bigint * interval '1 millisecond'))")
}

pub(crate) fn zoned_ts(param: usize) -> String {
    format!(
        "('1970-01-01 00:00:00+00'::timestamptz + (${param}::bigint * interval '1 millisecond'))"
    )
}

pub(crate) async fn lock_row(
    conn: &mut PgConnection,
    id: &str,
) -> Result<Option<LockedRow>, sqlx::Error> {
    let row = sqlx::query(&format!(
        "SELECT {LOCKED_COLUMNS} FROM {OM_TABLE} WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await?;
    row.as_ref().map(locked_row_from).transpose()
}

pub(crate) async fn lock_row_tenant_scoped(
    conn: &mut PgConnection,
    scope: &MemoryScope,
    id: &str,
) -> Result<Option<LockedRow>, sqlx::Error> {
    let row = sqlx::query(&format!(
        "SELECT {LOCKED_COLUMNS} FROM {OM_TABLE} WHERE id = $1 AND org_id = $2 AND project_id = $3 FOR UPDATE"
    ))
    .bind(id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(conn)
    .await?;
    row.as_ref().map(locked_row_from).transpose()
}

async fn latest_head_id_tenant_scoped(
    conn: &mut PgConnection,
    scope: &MemoryScope,
    key: &str,
) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query(&format!(
        "SELECT id FROM {OM_TABLE} WHERE \"lookupKey\" = $1 AND org_id = $2 AND project_id = $3 ORDER BY {GENERATION_ORDER} LIMIT 1"
    ))
    .bind(key)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(conn)
    .await?;
    row.map(|row| row.try_get("id")).transpose()
}

async fn resolve_live_tenant_scoped(
    conn: &mut PgConnection,
    scope: &MemoryScope,
    row: LockedRow,
) -> Result<LockedRow, OmLifecycleError> {
    let mut current = row;
    let mut hop = 0;
    while current.superseded_by.is_some() {
        let head = if hop < MAX_HEAD_HOPS {
            latest_head_id_tenant_scoped(&mut *conn, scope, &current.lookup_key).await?
        } else {
            None
        };
        let locked = match head {
            Some(head) if head != current.id => {
                lock_row_tenant_scoped(&mut *conn, scope, &head).await?
            }
            _ => None,
        };
        current = locked.ok_or_else(|| OmLifecycleError::NoLiveHead {
            id: current.id.clone(),
        })?;
        hop += 1;
    }
    Ok(current)
}

async fn latest_head_id(conn: &mut PgConnection, key: &str) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query(&format!(
        "SELECT id FROM {OM_TABLE} WHERE \"lookupKey\" = $1 ORDER BY {GENERATION_ORDER} LIMIT 1"
    ))
    .bind(key)
    .fetch_optional(conn)
    .await?;
    row.map(|row| row.try_get("id")).transpose()
}

async fn resolve_live(
    conn: &mut PgConnection,
    row: LockedRow,
) -> Result<LockedRow, OmLifecycleError> {
    let mut current = row;
    let mut hop = 0;
    while current.superseded_by.is_some() {
        let head = if hop < MAX_HEAD_HOPS {
            latest_head_id(&mut *conn, &current.lookup_key).await?
        } else {
            None
        };
        let locked = match head {
            Some(head) if head != current.id => lock_row(&mut *conn, &head).await?,
            _ => None,
        };
        current = locked.ok_or_else(|| OmLifecycleError::NoLiveHead {
            id: current.id.clone(),
        })?;
        hop += 1;
    }
    Ok(current)
}

pub(crate) async fn fetch_record(
    conn: &mut PgConnection,
    id: &str,
) -> Result<ObservationalMemoryRecord, OmLifecycleError> {
    let row = sqlx::query(&format!("{SELECT_RECORD} WHERE id = $1"))
        .bind(id)
        .fetch_one(conn)
        .await?;
    Ok(record_from_row(&row)?)
}

pub async fn commit_active_observations(
    pool: &PgPool,
    input: CommitInput<'_>,
    clock: &dyn OmClock,
) -> Result<CommitOutcome, OmLifecycleError> {
    let now = clock.now_ms();
    let observed_ids = input
        .observed_message_ids
        .map(serde_json::to_string)
        .transpose()
        .map_err(OmRecordError::from)?;
    let mut tx = pool.begin().await?;
    let row = lock_row(&mut tx, input.id)
        .await?
        .ok_or_else(|| OmLifecycleError::NotFound {
            id: input.id.to_owned(),
        })?;
    if row.superseded_by.is_some() {
        return Ok(CommitOutcome::Retired);
    }
    if input
        .expected_active_observations
        .is_some_and(|expected| expected != row.active_observations)
    {
        return Ok(CommitOutcome::Conflict);
    }
    let cursor = row
        .last_observed_at_ms
        .map_or(input.last_observed_at_ms, |stored| {
            stored.max(input.last_observed_at_ms)
        });
    sqlx::query(&format!(
        r#"UPDATE {OM_TABLE} SET
            "activeObservations" = $1,
            "lastObservedAt" = {cursor_naive}, "lastObservedAtZ" = {cursor_zoned},
            "pendingMessageTokens" = 0,
            "observationTokenCount" = $2,
            "totalTokensObserved" = "totalTokensObserved" + $2,
            "observedMessageIds" = $3::jsonb,
            "updatedAt" = {now_naive}, "updatedAtZ" = {now_zoned}
          WHERE id = $4"#,
        cursor_naive = naive_ts(5),
        cursor_zoned = zoned_ts(5),
        now_naive = naive_ts(6),
        now_zoned = zoned_ts(6),
    ))
    .bind(input.observations)
    .bind(js_round(input.token_count))
    .bind(observed_ids)
    .bind(input.id)
    .bind(cursor)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(CommitOutcome::Applied)
}

pub async fn commit_active_observations_tenant_scoped(
    pool: &PgPool,
    scope: &MemoryScope,
    input: CommitInput<'_>,
    clock: &dyn OmClock,
) -> Result<CommitOutcome, OmLifecycleError> {
    let mut tx = pool.begin().await?;
    let result = commit_active_observations_tenant_scoped_in(&mut tx, scope, input, clock).await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn commit_active_observations_tenant_scoped_in(
    tx: &mut PgConnection,
    scope: &MemoryScope,
    input: CommitInput<'_>,
    clock: &dyn OmClock,
) -> Result<CommitOutcome, OmLifecycleError> {
    let now = clock.now_ms();
    let observed_ids = input
        .observed_message_ids
        .map(serde_json::to_string)
        .transpose()
        .map_err(OmRecordError::from)?;
    let row = lock_row_tenant_scoped(&mut *tx, scope, input.id)
        .await?
        .ok_or_else(|| OmLifecycleError::NotFound {
            id: input.id.to_owned(),
        })?;
    if row.superseded_by.is_some() {
        return Ok(CommitOutcome::Retired);
    }
    let row = resolve_live_tenant_scoped(&mut *tx, scope, row).await?;
    if input
        .expected_active_observations
        .is_some_and(|expected| expected != row.active_observations)
    {
        return Ok(CommitOutcome::Conflict);
    }
    let cursor = row
        .last_observed_at_ms
        .map_or(input.last_observed_at_ms, |stored| {
            stored.max(input.last_observed_at_ms)
        });
    sqlx::query(&format!(
        r#"UPDATE {OM_TABLE} SET
            "activeObservations" = $1,
            "lastObservedAt" = {cursor_naive}, "lastObservedAtZ" = {cursor_zoned},
            "pendingMessageTokens" = 0,
            "observationTokenCount" = $2,
            "totalTokensObserved" = "totalTokensObserved" + $2,
            "observedMessageIds" = $3::jsonb,
            "updatedAt" = {now_naive}, "updatedAtZ" = {now_zoned}
          WHERE id = $4 AND org_id = $7 AND project_id = $8"#,
        cursor_naive = naive_ts(5),
        cursor_zoned = zoned_ts(5),
        now_naive = naive_ts(6),
        now_zoned = zoned_ts(6),
    ))
    .bind(input.observations)
    .bind(js_round(input.token_count))
    .bind(observed_ids)
    .bind(&row.id)
    .bind(cursor)
    .bind(now)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .execute(&mut *tx)
    .await?;
    Ok(CommitOutcome::Applied)
}

pub async fn set_pending_message_tokens_tenant_scoped(
    pool: &PgPool,
    scope: &MemoryScope,
    clock: &dyn OmClock,
    id: &str,
    token_count: f64,
) -> Result<(), OmLifecycleError> {
    let mut tx = pool.begin().await?;
    set_pending_message_tokens_tenant_scoped_in(&mut tx, scope, clock, id, token_count).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn set_pending_message_tokens_tenant_scoped_in(
    tx: &mut PgConnection,
    scope: &MemoryScope,
    clock: &dyn OmClock,
    id: &str,
    token_count: f64,
) -> Result<(), OmLifecycleError> {
    let now = clock.now_ms();
    let row = lock_row_tenant_scoped(&mut *tx, scope, id)
        .await?
        .ok_or_else(|| OmLifecycleError::NotFound { id: id.to_owned() })?;
    let target = resolve_live_tenant_scoped(&mut *tx, scope, row).await?;
    sqlx::query(&format!(
        r#"UPDATE {OM_TABLE} SET "pendingMessageTokens" = $1,
          "updatedAt" = {naive}, "updatedAtZ" = {zoned}
          WHERE id = $3 AND org_id = $4 AND project_id = $5"#,
        naive = naive_ts(2),
        zoned = zoned_ts(2),
    ))
    .bind(js_round(token_count))
    .bind(now)
    .bind(&target.id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .execute(&mut *tx)
    .await?;
    Ok(())
}

pub async fn update_active_observations(
    pool: &PgPool,
    input: CommitInput<'_>,
    clock: &dyn OmClock,
) -> Result<(), OmLifecycleError> {
    match commit_active_observations(pool, input, clock).await? {
        CommitOutcome::Applied => Ok(()),
        CommitOutcome::Retired => Err(OmLifecycleError::Superseded {
            id: input.id.to_owned(),
        }),
        CommitOutcome::Conflict => Err(OmLifecycleError::Changed {
            id: input.id.to_owned(),
        }),
    }
}

struct ReflectionPlan {
    observations: String,
    token_count: i64,
}

pub(crate) use crate::memory::js::{is_js_space as is_js_whitespace, js_trim_start};

fn plan_reflection_text(
    stored_observations: &str,
    stored_token_count: i64,
    snapshot_observations: &str,
    snapshot_token_count: i64,
    reflection: &str,
    token_count: i64,
) -> Option<ReflectionPlan> {
    if stored_observations == snapshot_observations {
        return Some(ReflectionPlan {
            observations: reflection.to_owned(),
            token_count,
        });
    }
    let tail = js_trim_start(stored_observations.strip_prefix(snapshot_observations)?);
    if tail.chars().all(is_js_whitespace) {
        return Some(ReflectionPlan {
            observations: reflection.to_owned(),
            token_count,
        });
    }
    let observations = if reflection.is_empty() {
        tail.to_owned()
    } else {
        format!("{reflection}\n\n{tail}")
    };
    Some(ReflectionPlan {
        observations,
        token_count: token_count + (stored_token_count - snapshot_token_count).max(0),
    })
}

pub async fn create_reflection_generation(
    pool: &PgPool,
    input: ReflectionInput<'_>,
    clock: &dyn OmClock,
) -> Result<ObservationalMemoryRecord, OmLifecycleError> {
    let current = input.current_record;
    let key = lookup_key(current.thread_id.as_deref(), &current.resource_id);
    let mut tx = pool.begin().await?;
    lock_lookup_key(&mut *tx, &key).await?;
    let Some(row) = lock_row(&mut tx, &current.id).await? else {
        return Ok(current.clone());
    };
    if row.superseded_by.is_some() {
        let live = resolve_live(&mut tx, row).await?;
        return fetch_record(&mut tx, &live.id).await;
    }
    let stored_id = row.id.clone();
    let Some(plan) = plan_reflection_text(
        &row.active_observations,
        row.observation_token_count,
        &current.active_observations,
        current.observation_token_count,
        input.reflection,
        input.token_count,
    ) else {
        return fetch_record(&mut tx, &stored_id).await;
    };
    let now = clock.now_ms();
    roll_over(&mut tx, now, &stored_id, &plan, input.new_record_id).await?;
    let record = fetch_record(&mut tx, input.new_record_id).await?;
    tx.commit().await?;
    Ok(record)
}

async fn roll_over(
    conn: &mut PgConnection,
    now: i64,
    stored_id: &str,
    plan: &ReflectionPlan,
    new_id: &str,
) -> Result<(), OmLifecycleError> {
    sqlx::query(&format!(
        r#"INSERT INTO {OM_TABLE} (
        id, "lookupKey", scope, "resourceId", "threadId",
        "activeObservations", "activeObservationsPendingUpdate",
        "originType", config, "generationCount", "lastObservedAt", "lastObservedAtZ",
        "lastReflectionAt", "lastReflectionAtZ",
        "pendingMessageTokens", "totalTokensObserved", "observationTokenCount",
        "bufferedObservationChunks",
        "isObserving", "isReflecting", "isBufferingObservation", "isBufferingReflection",
        "lastBufferedAtTokens", "lastBufferedAtTime",
        "observedTimezone", metadata, "supersededBy",
        "createdAt", "createdAtZ", "updatedAt", "updatedAtZ"
      )
      SELECT
        $1, "lookupKey", scope, "resourceId", "threadId",
        $2, NULL,
        'reflection', config, "generationCount" + 1, "lastObservedAt", "lastObservedAtZ",
        {refl_naive}, {refl_zoned},
        "pendingMessageTokens", "totalTokensObserved", $3,
        "bufferedObservationChunks",
        false, false, "isBufferingObservation", false, "lastBufferedAtTokens", "lastBufferedAtTime",
        "observedTimezone", metadata, NULL,
        {now_naive}, {now_zoned}, {now_naive}, {now_zoned}
      FROM {OM_TABLE} WHERE id = $4"#,
        refl_naive = naive_ts(5),
        refl_zoned = zoned_ts(5),
        now_naive = naive_ts(5),
        now_zoned = zoned_ts(5),
    ))
    .bind(new_id)
    .bind(&plan.observations)
    .bind(plan.token_count)
    .bind(stored_id)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    let retired = sqlx::query(&format!(
        r#"UPDATE {OM_TABLE} SET "supersededBy" = $1, "bufferedObservationChunks" = NULL,
          "updatedAt" = {now_naive}, "updatedAtZ" = {now_zoned}
          WHERE id = $3 AND "supersededBy" IS NULL"#,
        now_naive = naive_ts(2),
        now_zoned = zoned_ts(2),
    ))
    .bind(new_id)
    .bind(now)
    .bind(stored_id)
    .execute(&mut *conn)
    .await?;
    if retired.rows_affected() != 1 {
        return Err(OmLifecycleError::RetireFailed {
            id: stored_id.to_owned(),
        });
    }
    Ok(())
}

async fn set_flag(
    pool: &PgPool,
    clock: &dyn OmClock,
    column: &'static str,
    id: &str,
    value: bool,
) -> Result<(), OmLifecycleError> {
    let now = clock.now_ms();
    let result = sqlx::query(&format!(
        r#"UPDATE {OM_TABLE} SET "{column}" = $1, "updatedAt" = {naive}, "updatedAtZ" = {zoned}
          WHERE id = $4"#,
        naive = naive_ts(2),
        zoned = zoned_ts(3),
    ))
    .bind(value)
    .bind(now)
    .bind(now)
    .bind(id)
    .execute(pool)
    .await?;
    if result.rows_affected() == 0 {
        return Err(OmLifecycleError::NotFound { id: id.to_owned() });
    }
    Ok(())
}

pub async fn set_reflecting_flag(
    pool: &PgPool,
    clock: &dyn OmClock,
    id: &str,
    is_reflecting: bool,
) -> Result<(), OmLifecycleError> {
    set_flag(pool, clock, "isReflecting", id, is_reflecting).await
}

pub async fn set_observing_flag(
    pool: &PgPool,
    clock: &dyn OmClock,
    id: &str,
    is_observing: bool,
) -> Result<(), OmLifecycleError> {
    set_flag(pool, clock, "isObserving", id, is_observing).await
}

pub async fn set_buffering_reflection_flag(
    pool: &PgPool,
    clock: &dyn OmClock,
    id: &str,
    is_buffering: bool,
) -> Result<(), OmLifecycleError> {
    set_flag(pool, clock, "isBufferingReflection", id, is_buffering).await
}

pub async fn set_buffering_observation_flag(
    pool: &PgPool,
    clock: &dyn OmClock,
    id: &str,
    is_buffering: bool,
    last_buffered_at_tokens: Option<f64>,
) -> Result<(), OmLifecycleError> {
    let now = clock.now_ms();
    let mut tx = pool.begin().await?;
    let row = lock_row(&mut tx, id)
        .await?
        .ok_or_else(|| OmLifecycleError::NotFound { id: id.to_owned() })?;
    let target = resolve_live(&mut tx, row).await?;
    match last_buffered_at_tokens {
        Some(tokens) => {
            sqlx::query(&format!(
                r#"UPDATE {OM_TABLE} SET "isBufferingObservation" = $1,
                  "lastBufferedAtTokens" = $2,
                  "updatedAt" = {naive}, "updatedAtZ" = {zoned}
                  WHERE id = $4"#,
                naive = naive_ts(3),
                zoned = zoned_ts(3),
            ))
            .bind(is_buffering)
            .bind(js_round(tokens))
            .bind(now)
            .bind(&target.id)
            .execute(&mut *tx)
            .await?;
        }
        None => {
            sqlx::query(&format!(
                r#"UPDATE {OM_TABLE} SET "isBufferingObservation" = $1,
                  "updatedAt" = {naive}, "updatedAtZ" = {zoned}
                  WHERE id = $3"#,
                naive = naive_ts(2),
                zoned = zoned_ts(2),
            ))
            .bind(is_buffering)
            .bind(now)
            .bind(&target.id)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

pub async fn set_pending_message_tokens(
    pool: &PgPool,
    clock: &dyn OmClock,
    id: &str,
    token_count: f64,
) -> Result<(), OmLifecycleError> {
    let now = clock.now_ms();
    let mut tx = pool.begin().await?;
    let row = lock_row(&mut tx, id)
        .await?
        .ok_or_else(|| OmLifecycleError::NotFound { id: id.to_owned() })?;
    let target = resolve_live(&mut tx, row).await?;
    sqlx::query(&format!(
        r#"UPDATE {OM_TABLE} SET "pendingMessageTokens" = $1,
          "updatedAt" = {naive}, "updatedAtZ" = {zoned}
          WHERE id = $3"#,
        naive = naive_ts(2),
        zoned = zoned_ts(2),
    ))
    .bind(js_round(token_count))
    .bind(now)
    .bind(&target.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn clear_observational_memory(
    pool: &PgPool,
    thread_id: Option<&str>,
    resource_id: &str,
) -> Result<(), OmLifecycleError> {
    let key = lookup_key(thread_id, resource_id);
    sqlx::query(&format!("DELETE FROM {OM_TABLE} WHERE \"lookupKey\" = $1"))
        .bind(key)
        .execute(pool)
        .await?;
    Ok(())
}
