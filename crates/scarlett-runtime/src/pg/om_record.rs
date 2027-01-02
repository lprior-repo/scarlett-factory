use super::memory_api::MemoryScope;
use crate::memory::om::record::ObservationalMemoryRecord;
use serde_json::Value;
use sqlx::{PgExecutor, PgPool, Row, postgres::PgRow};
use thiserror::Error;

pub(crate) const OM_TABLE: &str = "\"public\".\"scarlett_observational_memory\"";
pub(crate) const GENERATION_ORDER: &str = "\"generationCount\" DESC, \"createdAt\" ASC, id ASC";

pub(crate) const SELECT_RECORD: &str = r#"SELECT id, scope, "threadId", "resourceId",
    FLOOR(EXTRACT(EPOCH FROM "createdAtZ") * 1000)::bigint AS created_at_ms,
    FLOOR(EXTRACT(EPOCH FROM "updatedAtZ") * 1000)::bigint AS updated_at_ms,
    FLOOR(EXTRACT(EPOCH FROM "lastObservedAtZ") * 1000)::bigint AS last_observed_at_ms,
    "originType", "generationCount", "activeObservations",
    "bufferedObservationChunks", "activeObservationsPendingUpdate",
    "bufferedObservationTokens", "bufferedReflection", "bufferedReflectionTokens",
    "bufferedReflectionInputTokens", "reflectedObservationLineCount",
    "totalTokensObserved", "observationTokenCount", "pendingMessageTokens",
    "isReflecting", "isObserving", "isBufferingObservation", "isBufferingReflection",
    "lastBufferedAtTokens",
    FLOOR(EXTRACT(EPOCH FROM ("lastBufferedAtTime" AT TIME ZONE 'UTC')) * 1000)::bigint
        AS last_buffered_at_time_ms,
    config, metadata, "observedMessageIds", "observedTimezone", "supersededBy"
    FROM "public"."scarlett_observational_memory""#;

#[derive(Debug, Error)]
pub enum OmRecordError {
    #[error("PostgreSQL query failed for observational memory")]
    Database(#[from] sqlx::Error),
    #[error("observational memory JSON column could not be encoded or decoded")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug)]
pub struct InitializeInput<'a> {
    pub id: &'a str,
    pub now_ms: i64,
    pub scope: &'a str,
    pub thread_id: Option<&'a str>,
    pub resource_id: &'a str,
    pub config: &'a Value,
    pub observed_timezone: Option<&'a str>,
}

pub fn lookup_key(thread_id: Option<&str>, resource_id: &str) -> String {
    match thread_id.filter(|thread| !thread.is_empty()) {
        Some(thread) => format!("thread:{thread}"),
        None => format!("resource:{resource_id}"),
    }
}

pub(crate) async fn lock_lookup_key<'e, E: PgExecutor<'e>>(
    executor: E,
    key: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{OM_TABLE}:{key}"))
        .execute(executor)
        .await?;
    Ok(())
}

pub async fn get_observational_memory(
    pool: &PgPool,
    thread_id: Option<&str>,
    resource_id: &str,
) -> Result<Option<ObservationalMemoryRecord>, OmRecordError> {
    let key = lookup_key(thread_id, resource_id);
    let row = sqlx::query(&format!(
        "{SELECT_RECORD} WHERE \"lookupKey\" = $1 ORDER BY {GENERATION_ORDER} LIMIT 1"
    ))
    .bind(key)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(record_from_row).transpose()
}

pub async fn get_observational_memory_tenant_scoped<'e>(
    executor: impl PgExecutor<'e>,
    scope: &MemoryScope,
    thread_id: Option<&str>,
    resource_id: &str,
) -> Result<Option<ObservationalMemoryRecord>, OmRecordError> {
    let key = lookup_key(thread_id, resource_id);
    let row = sqlx::query(&format!(
        "{SELECT_RECORD} WHERE \"lookupKey\" = $1 AND org_id = $2 AND project_id = $3 ORDER BY {GENERATION_ORDER} LIMIT 1"
    ))
    .bind(key)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(executor)
    .await?;
    row.as_ref().map(record_from_row).transpose()
}

pub async fn initialize_observational_memory_tenant_scoped(
    pool: &PgPool,
    scope: &MemoryScope,
    input: InitializeInput<'_>,
) -> Result<ObservationalMemoryRecord, OmRecordError> {
    let mut tx = pool.begin().await?;
    let record = initialize_observational_memory_tenant_scoped_in(&mut tx, scope, input).await?;
    tx.commit().await?;
    Ok(record)
}

pub async fn initialize_observational_memory_tenant_scoped_in(
    tx: &mut sqlx::PgConnection,
    scope: &MemoryScope,
    input: InitializeInput<'_>,
) -> Result<ObservationalMemoryRecord, OmRecordError> {
    let key = lookup_key(input.thread_id, input.resource_id);
    lock_lookup_key(
        &mut *tx,
        &format!("{}:{}:{}", scope.org_id(), scope.project_id(), key),
    )
    .await?;
    let existing = sqlx::query(&format!(
        "{SELECT_RECORD} WHERE \"lookupKey\" = $1 AND org_id = $2 AND project_id = $3 ORDER BY {GENERATION_ORDER} LIMIT 1"
    ))
    .bind(&key)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(row) = existing {
        return record_from_row(&row);
    }
    let record = new_record(input);
    insert_observational_memory_record_tenant_scoped(&mut *tx, scope, &record).await?;
    Ok(record)
}

pub async fn insert_observational_memory_record_tenant_scoped<'e, E: PgExecutor<'e>>(
    executor: E,
    scope: &MemoryScope,
    record: &ObservationalMemoryRecord,
) -> Result<(), OmRecordError> {
    insert_record(executor, Some(scope), record).await
}

pub async fn initialize_observational_memory(
    pool: &PgPool,
    input: InitializeInput<'_>,
) -> Result<ObservationalMemoryRecord, OmRecordError> {
    let key = lookup_key(input.thread_id, input.resource_id);
    let mut tx = pool.begin().await?;
    lock_lookup_key(&mut *tx, &key).await?;
    let existing = sqlx::query(&format!(
        "{SELECT_RECORD} WHERE \"lookupKey\" = $1 ORDER BY {GENERATION_ORDER} LIMIT 1"
    ))
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(row) = existing {
        let record = record_from_row(&row)?;
        tx.commit().await?;
        return Ok(record);
    }
    let record = new_record(input);
    insert_observational_memory_record(&mut *tx, &record).await?;
    tx.commit().await?;
    Ok(record)
}

fn new_record(input: InitializeInput<'_>) -> ObservationalMemoryRecord {
    ObservationalMemoryRecord {
        id: input.id.to_owned(),
        scope: input.scope.to_owned(),
        thread_id: input.thread_id.map(str::to_owned),
        resource_id: input.resource_id.to_owned(),
        created_at_ms: input.now_ms,
        updated_at_ms: input.now_ms,
        last_observed_at_ms: None,
        origin_type: "initial".to_owned(),
        generation_count: 0,
        active_observations: String::new(),
        buffered_observation_chunks: None,
        buffered_observations: None,
        buffered_observation_tokens: None,
        buffered_reflection: None,
        buffered_reflection_tokens: None,
        buffered_reflection_input_tokens: None,
        reflected_observation_line_count: None,
        total_tokens_observed: 0,
        observation_token_count: 0,
        pending_message_tokens: 0,
        is_reflecting: false,
        is_observing: false,
        is_buffering_observation: false,
        is_buffering_reflection: false,
        last_buffered_at_tokens: 0,
        last_buffered_at_time_ms: None,
        config: input.config.clone(),
        metadata: None,
        observed_message_ids: None,
        observed_timezone: input.observed_timezone.map(str::to_owned),
        superseded_by: None,
    }
}

pub async fn insert_observational_memory_record<'e, E: PgExecutor<'e>>(
    executor: E,
    record: &ObservationalMemoryRecord,
) -> Result<(), OmRecordError> {
    insert_record(executor, None, record).await
}

async fn insert_record<'e, E: PgExecutor<'e>>(
    executor: E,
    scope: Option<&MemoryScope>,
    record: &ObservationalMemoryRecord,
) -> Result<(), OmRecordError> {
    let key = lookup_key(record.thread_id.as_deref(), &record.resource_id);
    let config = serde_json::to_string(&record.config)?;
    let sql = format!(
        "INSERT INTO {OM_TABLE} (
          id, \"lookupKey\", scope, \"resourceId\", \"threadId\",
          \"activeObservations\", \"activeObservationsPendingUpdate\", \"bufferedObservationTokens\",
          \"originType\", config, \"generationCount\", \"lastObservedAt\", \"lastObservedAtZ\",
          \"lastReflectionAt\", \"lastReflectionAtZ\",
          \"pendingMessageTokens\", \"totalTokensObserved\", \"observationTokenCount\",
          \"observedMessageIds\", \"bufferedObservationChunks\",
          \"bufferedReflection\", \"bufferedReflectionTokens\", \"bufferedReflectionInputTokens\",
          \"reflectedObservationLineCount\",
          \"isObserving\", \"isReflecting\", \"isBufferingObservation\", \"isBufferingReflection\",
          \"lastBufferedAtTokens\", \"lastBufferedAtTime\",
          \"observedTimezone\", metadata, \"createdAt\", \"createdAtZ\", \"updatedAt\", \"updatedAtZ\",
          \"supersededBy\", org_id, project_id
        ) VALUES (
          $1, $2, $3, $4, $5, $6, $7, $8::bigint::integer, $9, $10, $11::bigint::integer,
          (to_timestamp($12::bigint::float8 / 1000.0) AT TIME ZONE 'UTC'), to_timestamp($13::bigint::float8 / 1000.0),
          NULL, NULL,
          $14::bigint::integer, $15::bigint::integer, $16::bigint::integer, $17, $18,
          $19, $20::bigint::integer, $21::bigint::integer, $22::bigint::integer,
          $23, $24, $25, $26,
          $27::bigint::integer, (to_timestamp($28::bigint::float8 / 1000.0) AT TIME ZONE 'UTC'),
          $29, $30,
          (to_timestamp($31::bigint::float8 / 1000.0) AT TIME ZONE 'UTC'), to_timestamp($32::bigint::float8 / 1000.0),
          (to_timestamp($33::bigint::float8 / 1000.0) AT TIME ZONE 'UTC'), to_timestamp($34::bigint::float8 / 1000.0),
          $35, $36, $37
        )"
    );
    sqlx::query(&sql)
        .bind(&record.id)
        .bind(key)
        .bind(&record.scope)
        .bind(&record.resource_id)
        .bind(
            record
                .thread_id
                .as_deref()
                .filter(|thread| !thread.is_empty()),
        )
        .bind(&record.active_observations)
        .bind(&record.buffered_observations)
        .bind(record.buffered_observation_tokens)
        .bind(&record.origin_type)
        .bind(config)
        .bind(record.generation_count)
        .bind(record.last_observed_at_ms)
        .bind(record.last_observed_at_ms)
        .bind(record.pending_message_tokens)
        .bind(record.total_tokens_observed)
        .bind(record.observation_token_count)
        .bind(&record.observed_message_ids)
        .bind(&record.buffered_observation_chunks)
        .bind(&record.buffered_reflection)
        .bind(record.buffered_reflection_tokens)
        .bind(record.buffered_reflection_input_tokens)
        .bind(record.reflected_observation_line_count)
        .bind(record.is_observing)
        .bind(record.is_reflecting)
        .bind(record.is_buffering_observation)
        .bind(record.is_buffering_reflection)
        .bind(record.last_buffered_at_tokens)
        .bind(record.last_buffered_at_time_ms)
        .bind(&record.observed_timezone)
        .bind(&record.metadata)
        .bind(record.created_at_ms)
        .bind(record.created_at_ms)
        .bind(record.updated_at_ms)
        .bind(record.updated_at_ms)
        .bind(&record.superseded_by)
        .bind(scope.map(MemoryScope::org_id))
        .bind(scope.map(MemoryScope::project_id))
        .execute(executor)
        .await?;
    Ok(())
}

pub(crate) fn record_from_row(row: &PgRow) -> Result<ObservationalMemoryRecord, OmRecordError> {
    let config_text: String = row.try_get("config")?;
    let config = if config_text.is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        serde_json::from_str(&config_text)?
    };
    Ok(ObservationalMemoryRecord {
        id: row.try_get("id")?,
        scope: row.try_get("scope")?,
        thread_id: row
            .try_get::<Option<String>, _>("threadId")?
            .filter(|thread| !thread.is_empty()),
        resource_id: row.try_get("resourceId")?,
        created_at_ms: row.try_get("created_at_ms")?,
        updated_at_ms: row.try_get("updated_at_ms")?,
        last_observed_at_ms: row.try_get("last_observed_at_ms")?,
        origin_type: row.try_get("originType")?,
        generation_count: i64::from(row.try_get::<i32, _>("generationCount")?),
        active_observations: row.try_get("activeObservations")?,
        buffered_observation_chunks: row.try_get("bufferedObservationChunks")?,
        buffered_observations: row.try_get("activeObservationsPendingUpdate")?,
        buffered_observation_tokens: opt_i32(row, "bufferedObservationTokens")?,
        buffered_reflection: row.try_get("bufferedReflection")?,
        buffered_reflection_tokens: opt_i32(row, "bufferedReflectionTokens")?,
        buffered_reflection_input_tokens: opt_i32(row, "bufferedReflectionInputTokens")?,
        reflected_observation_line_count: opt_i32(row, "reflectedObservationLineCount")?,
        total_tokens_observed: i64::from(row.try_get::<i32, _>("totalTokensObserved")?),
        observation_token_count: i64::from(row.try_get::<i32, _>("observationTokenCount")?),
        pending_message_tokens: i64::from(row.try_get::<i32, _>("pendingMessageTokens")?),
        is_reflecting: row.try_get("isReflecting")?,
        is_observing: row.try_get("isObserving")?,
        is_buffering_observation: row.try_get("isBufferingObservation")?,
        is_buffering_reflection: row.try_get("isBufferingReflection")?,
        last_buffered_at_tokens: i64::from(row.try_get::<i32, _>("lastBufferedAtTokens")?),
        last_buffered_at_time_ms: row.try_get("last_buffered_at_time_ms")?,
        config,
        metadata: row.try_get("metadata")?,
        observed_message_ids: row.try_get("observedMessageIds")?,
        observed_timezone: row.try_get("observedTimezone")?,
        superseded_by: row.try_get("supersededBy")?,
    })
}

fn opt_i32(row: &PgRow, column: &str) -> Result<Option<i64>, sqlx::Error> {
    Ok(row.try_get::<Option<i32>, _>(column)?.map(i64::from))
}
