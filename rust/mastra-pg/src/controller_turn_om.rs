use indexmap::IndexMap;
use serde_json::{Number, Value};
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgRow};
use thiserror::Error;

use crate::controller_turn_messages::TurnScope;
use crate::js_json::parse_js;
use crate::js_value::{JsValue, js_str, js_stringify, js_text, truthy};
use crate::memory_threads::THREADS;

pub const OBSERVATIONAL_MEMORY_TABLE: &str = "public.mastra_observational_memory";

const OM_GENERATION_ORDER: &str = r#""generationCount" DESC, "createdAt" ASC, id ASC"#;

const OM_MAX_HEAD_HOPS: usize = 3;

const DEFAULT_MESSAGE_THRESHOLD: f64 = 30_000.0;
const DEFAULT_REFLECTION_THRESHOLD: f64 = 40_000.0;

const OM_RECORD_COLUMNS: &str = r#"id, "lookupKey", scope, "resourceId", "threadId", "originType",
    "activeObservations", "activeObservationsPendingUpdate", "generationCount",
    "totalTokensObserved", "observationTokenCount", "pendingMessageTokens",
    "isObserving", "isReflecting", "isBufferingObservation", "isBufferingReflection",
    "lastBufferedAtTokens", "bufferedObservationTokens", "bufferedReflection",
    "bufferedReflectionTokens", "bufferedReflectionInputTokens",
    "reflectedObservationLineCount", config, metadata, "observedMessageIds",
    "bufferedObservationChunks", "observedTimezone", "supersededBy",
    to_char("lastObservedAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS last_observed_at,
    to_char("lastBufferedAtTime", 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS last_buffered_at_time,
    to_char("createdAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at,
    to_char("updatedAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS updated_at"#;

const FIRST_TURN_INSERT: &str = r#"INSERT INTO public.mastra_observational_memory (
    id, "lookupKey", scope, "resourceId", "threadId",
    "activeObservations", "activeObservationsPendingUpdate",
    "originType", config, "generationCount",
    "lastObservedAt", "lastObservedAtZ", "lastReflectionAt", "lastReflectionAtZ",
    "pendingMessageTokens", "totalTokensObserved", "observationTokenCount",
    "isObserving", "isReflecting", "isBufferingObservation", "isBufferingReflection",
    "lastBufferedAtTokens", "lastBufferedAtTime",
    "observedTimezone", "createdAt", "createdAtZ", "updatedAt", "updatedAtZ"
) VALUES (
    gen_random_uuid(), $1, $2, $3, $4,
    '', NULL,
    'initial', $5, 0,
    NULL, NULL, NULL, NULL,
    0, 0, 0,
    false, false, false, false,
    0, NULL,
    $6, now(), now(), now(), now()
)
RETURNING id, to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at"#;

#[derive(Debug, Error)]
pub enum ControllerTurnOmError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("Observational memory scope requires nonempty thread and resource ids")]
    ScopeRequired,
    #[error("Mastra thread {thread_id} not found")]
    ThreadNotFound { thread_id: String },
    #[error("Mastra thread {thread_id} belongs to resource {resource_id}, not the scoped resource")]
    ThreadResourceMismatch { thread_id: String, resource_id: String },
    #[error("Observational memory record {id} not found")]
    RecordNotFound { id: String },
    #[error("Observational memory record {id} is superseded but no live head was found")]
    HeadMissing { id: String },
    #[error("Observational memory record {record_id} belongs to thread {:?} resource {resource_id}", thread_id.as_deref().unwrap_or(""))]
    RecordScopeMismatch { record_id: String, thread_id: Option<String>, resource_id: String },
    #[error("Observational memory record {id} stores invalid JSON in {column}")]
    InvalidJson { id: String, column: &'static str },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ObservationalMemoryRecord {
    pub id: String,
    pub scope: String,
    pub thread_id: Option<String>,
    pub resource_id: String,
    pub created_at: String,
    pub updated_at: String,
    pub last_observed_at: Option<String>,
    pub origin_type: String,
    pub generation_count: i64,
    pub active_observations: String,
    pub buffered_observation_chunks: Option<JsValue>,
    pub buffered_observations: Option<String>,
    pub buffered_observation_tokens: Option<i64>,
    pub buffered_reflection: Option<String>,
    pub buffered_reflection_tokens: Option<i64>,
    pub buffered_reflection_input_tokens: Option<i64>,
    pub reflected_observation_line_count: Option<i64>,
    pub total_tokens_observed: i64,
    pub observation_token_count: i64,
    pub pending_message_tokens: i64,
    pub is_reflecting: bool,
    pub is_observing: bool,
    pub is_buffering_observation: bool,
    pub is_buffering_reflection: bool,
    pub last_buffered_at_tokens: i64,
    pub last_buffered_at_time: Option<String>,
    pub config: JsValue,
    pub metadata: Option<JsValue>,
    pub observed_message_ids: Option<JsValue>,
    pub observed_timezone: Option<String>,
    pub superseded_by: Option<String>,
}

impl ObservationalMemoryRecord {
    pub fn lookup_key(&self) -> String {
        match self.thread_id.as_deref().filter(|id| !id.is_empty()) {
            Some(thread_id) => format!("thread:{thread_id}"),
            None => format!("resource:{}", self.resource_id),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct OmRecordInit<'a> {
    pub scope: &'a str,
    pub config: &'a Value,
    pub observed_timezone: &'a str,
}

pub async fn first_turn_record(
    pool: &PgPool,
    scope: TurnScope<'_>,
    init: &OmRecordInit<'_>,
) -> Result<ObservationalMemoryRecord, ControllerTurnOmError> {
    require_scope(scope)?;
    let lookup_key = om_lookup_key(scope);
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{OBSERVATIONAL_MEMORY_TABLE}:{lookup_key}"))
        .execute(&mut *tx)
        .await?;
    lock_thread_row(&mut tx, scope).await?;
    if let Some(row) = scoped_record_row(&mut tx, &lookup_key, scope).await? {
        let record = record_from_row(&row)?;
        tx.commit().await?;
        return Ok(record);
    }
    if let Some(row) = latest_record_row(&mut tx, &lookup_key).await? {
        return Err(ControllerTurnOmError::RecordScopeMismatch {
            record_id: row.try_get("id")?,
            thread_id: row.try_get("threadId")?,
            resource_id: row.try_get::<Option<String>, _>("resourceId")?.unwrap_or_default(),
        });
    }
    let record = insert_first_turn_record(&mut tx, scope, &lookup_key, init).await?;
    tx.commit().await?;
    Ok(record)
}

pub async fn persist_pending_message_tokens(
    pool: &PgPool,
    scope: TurnScope<'_>,
    record_id: &str,
    token_count: i64,
) -> Result<(), ControllerTurnOmError> {
    require_scope(scope)?;
    let lookup_key = om_lookup_key(scope);
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{OBSERVATIONAL_MEMORY_TABLE}:{lookup_key}"))
        .execute(&mut *tx)
        .await?;
    lock_thread_row(&mut tx, scope).await?;
    let row = lock_record_row(&mut tx, record_id)
        .await?
        .ok_or_else(|| ControllerTurnOmError::RecordNotFound { id: record_id.to_owned() })?;
    let row_thread: Option<String> = row.try_get("threadId")?;
    let row_resource: Option<String> = row.try_get("resourceId")?;
    if row_thread.as_deref() != Some(scope.thread_id)
        || row_resource.as_deref() != Some(scope.resource_id)
    {
        return Err(ControllerTurnOmError::RecordScopeMismatch {
            record_id: record_id.to_owned(),
            thread_id: row_thread,
            resource_id: row_resource.unwrap_or_default(),
        });
    }
    let target_id = resolve_live_head_id(&mut tx, &row, scope).await?;
    sqlx::query(&format!(
        "UPDATE {OBSERVATIONAL_MEMORY_TABLE} SET \"pendingMessageTokens\" = $1, \
         \"updatedAt\" = now(), \"updatedAtZ\" = now() \
         WHERE id = $2 AND \"threadId\" = $3 AND \"resourceId\" = $4"
    ))
    .bind(token_count)
    .bind(target_id)
    .bind(scope.thread_id)
    .bind(scope.resource_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub fn om_status_event(record: &ObservationalMemoryRecord, thread_id: &str) -> JsValue {
    let chunks = get_buffered_chunks(record);
    let pending_tokens = record.pending_message_tokens as f64;
    let observation_tokens = record.observation_token_count as f64;
    let message_threshold =
        config_threshold(&record.config, "observation", "messageTokens", DEFAULT_MESSAGE_THRESHOLD);
    let reflection_threshold = config_threshold(
        &record.config,
        "reflection",
        "observationTokens",
        DEFAULT_REFLECTION_THRESHOLD,
    );
    let buffered_message_tokens = chunks
        .iter()
        .map(|chunk| chunk_number(chunk, "messageTokens"))
        .sum::<f64>()
        .min(pending_tokens);
    let buffered_observation_tokens =
        chunks.iter().map(|chunk| chunk_number(chunk, "tokenCount")).sum::<f64>();
    let observation_status = if record.is_buffering_observation {
        "running"
    } else if chunks.is_empty() {
        "idle"
    } else {
        "complete"
    };
    let reflection_status = if record.is_buffering_reflection {
        "running"
    } else if record.buffered_reflection.is_some() {
        "complete"
    } else {
        "idle"
    };

    let active = js_obj([
        (
            "messages",
            js_obj([
                ("tokens", js_num(pending_tokens)),
                ("threshold", js_num(message_threshold)),
            ]),
        ),
        (
            "observations",
            js_obj([
                ("tokens", js_num(observation_tokens)),
                ("threshold", js_num(reflection_threshold)),
            ]),
        ),
    ]);
    let buffered = js_obj([
        (
            "observations",
            js_obj([
                ("status", JsValue::string(observation_status)),
                ("chunks", js_num(chunks.len() as f64)),
                ("messageTokens", js_num(buffered_message_tokens)),
                ("projectedMessageRemoval", js_num(0.0)),
                ("observationTokens", js_num(buffered_observation_tokens)),
            ]),
        ),
        (
            "reflection",
            js_obj([
                ("status", JsValue::string(reflection_status)),
                (
                    "inputObservationTokens",
                    js_num(record.buffered_reflection_input_tokens.unwrap_or(0) as f64),
                ),
                (
                    "observationTokens",
                    js_num(record.buffered_reflection_tokens.unwrap_or(0) as f64),
                ),
            ]),
        ),
    ]);
    let windows = js_obj([("active", active), ("buffered", buffered)]);

    js_obj([
        ("type", JsValue::string("om_status")),
        ("windows", windows),
        ("recordId", JsValue::string(&record.id)),
        ("threadId", JsValue::string(thread_id)),
        ("stepNumber", js_num(0.0)),
        ("generationCount", js_num(record.generation_count as f64)),
    ])
}

fn require_scope(scope: TurnScope<'_>) -> Result<(), ControllerTurnOmError> {
    if scope.thread_id.is_empty() || scope.resource_id.is_empty() {
        return Err(ControllerTurnOmError::ScopeRequired);
    }
    Ok(())
}

fn om_lookup_key(scope: TurnScope<'_>) -> String {
    format!("thread:{}", scope.thread_id)
}

async fn lock_thread_row(
    tx: &mut Transaction<'_, Postgres>,
    scope: TurnScope<'_>,
) -> Result<(), ControllerTurnOmError> {
    let sql = format!("SELECT \"resourceId\" FROM {THREADS} WHERE id = $1 FOR UPDATE");
    let row = sqlx::query(&sql).bind(scope.thread_id).fetch_optional(&mut **tx).await?;
    let Some(row) = row else {
        return Err(ControllerTurnOmError::ThreadNotFound {
            thread_id: scope.thread_id.to_owned(),
        });
    };
    let thread_resource: String = row.try_get("resourceId")?;
    if thread_resource != scope.resource_id {
        return Err(ControllerTurnOmError::ThreadResourceMismatch {
            thread_id: scope.thread_id.to_owned(),
            resource_id: thread_resource,
        });
    }
    Ok(())
}

async fn scoped_record_row(
    tx: &mut Transaction<'_, Postgres>,
    lookup_key: &str,
    scope: TurnScope<'_>,
) -> Result<Option<PgRow>, ControllerTurnOmError> {
    let sql = format!(
        "SELECT {OM_RECORD_COLUMNS} FROM {OBSERVATIONAL_MEMORY_TABLE} \
         WHERE \"lookupKey\" = $1 AND \"threadId\" = $2 AND \"resourceId\" = $3 \
         ORDER BY {OM_GENERATION_ORDER} LIMIT 1"
    );
    Ok(sqlx::query(&sql)
        .bind(lookup_key)
        .bind(scope.thread_id)
        .bind(scope.resource_id)
        .fetch_optional(&mut **tx)
        .await?)
}

async fn latest_record_row(
    tx: &mut Transaction<'_, Postgres>,
    lookup_key: &str,
) -> Result<Option<PgRow>, ControllerTurnOmError> {
    let sql = format!(
        "SELECT {OM_RECORD_COLUMNS} FROM {OBSERVATIONAL_MEMORY_TABLE} \
         WHERE \"lookupKey\" = $1 ORDER BY {OM_GENERATION_ORDER} LIMIT 1"
    );
    Ok(sqlx::query(&sql).bind(lookup_key).fetch_optional(&mut **tx).await?)
}

async fn lock_record_row(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
) -> Result<Option<PgRow>, ControllerTurnOmError> {
    let sql = format!(
        "SELECT {OM_RECORD_COLUMNS} FROM {OBSERVATIONAL_MEMORY_TABLE} WHERE id = $1 FOR UPDATE"
    );
    Ok(sqlx::query(&sql).bind(id).fetch_optional(&mut **tx).await?)
}

async fn resolve_live_head_id(
    tx: &mut Transaction<'_, Postgres>,
    row: &PgRow,
    scope: TurnScope<'_>,
) -> Result<String, ControllerTurnOmError> {
    let mut current_id: String = row.try_get("id")?;
    let mut lookup_key: String = row.try_get("lookupKey")?;
    let mut superseded_by: Option<String> = row.try_get("supersededBy")?;
    let mut hop = 0_usize;
    while superseded_by.is_some() {
        let head = if hop < OM_MAX_HEAD_HOPS {
            latest_record_row(tx, &lookup_key).await?
        } else {
            None
        };
        let locked = match head {
            Some(head_row) => {
                let head_id: String = head_row.try_get("id")?;
                if head_id == current_id {
                    None
                } else {
                    lock_record_row(tx, &head_id).await?
                }
            }
            None => None,
        };
        let locked =
            locked.ok_or_else(|| ControllerTurnOmError::HeadMissing { id: current_id.clone() })?;
        let head_thread: Option<String> = locked.try_get("threadId")?;
        let head_resource: Option<String> = locked.try_get("resourceId")?;
        if head_thread.as_deref() != Some(scope.thread_id)
            || head_resource.as_deref() != Some(scope.resource_id)
        {
            return Err(ControllerTurnOmError::RecordScopeMismatch {
                record_id: locked.try_get("id")?,
                thread_id: head_thread,
                resource_id: head_resource.unwrap_or_default(),
            });
        }
        current_id = locked.try_get("id")?;
        lookup_key = locked.try_get("lookupKey")?;
        superseded_by = locked.try_get("supersededBy")?;
        hop += 1;
    }
    Ok(current_id)
}

async fn insert_first_turn_record(
    tx: &mut Transaction<'_, Postgres>,
    scope: TurnScope<'_>,
    lookup_key: &str,
    init: &OmRecordInit<'_>,
) -> Result<ObservationalMemoryRecord, ControllerTurnOmError> {
    let config_json = js_stringify(&JsValue::from(init.config));
    let row = sqlx::query(FIRST_TURN_INSERT)
        .bind(lookup_key)
        .bind(init.scope)
        .bind(scope.resource_id)
        .bind(scope.thread_id)
        .bind(config_json)
        .bind((!init.observed_timezone.is_empty()).then(|| init.observed_timezone.to_owned()))
        .fetch_one(&mut **tx)
        .await?;
    let id: String = row.try_get("id")?;
    let created_at: String = row.try_get("created_at")?;
    Ok(fresh_record(id, created_at, scope, init))
}

fn fresh_record(
    id: String,
    created_at: String,
    scope: TurnScope<'_>,
    init: &OmRecordInit<'_>,
) -> ObservationalMemoryRecord {
    ObservationalMemoryRecord {
        id,
        scope: init.scope.to_owned(),
        thread_id: Some(scope.thread_id.to_owned()),
        resource_id: scope.resource_id.to_owned(),
        updated_at: created_at.clone(),
        created_at,
        last_observed_at: None,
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
        last_buffered_at_time: None,
        config: JsValue::from(init.config),
        metadata: None,
        observed_message_ids: None,
        observed_timezone: (!init.observed_timezone.is_empty())
            .then(|| init.observed_timezone.to_owned()),
        superseded_by: None,
    }
}

fn record_from_row(row: &PgRow) -> Result<ObservationalMemoryRecord, ControllerTurnOmError> {
    let id: String = row.try_get("id")?;
    let origin_type: String = row.try_get("originType")?;
    let config: String = row.try_get("config")?;
    let metadata: Option<Value> = row.try_get("metadata")?;
    let observed_message_ids: Option<Value> = row.try_get("observedMessageIds")?;
    let buffered_observation_chunks: Option<Value> = row.try_get("bufferedObservationChunks")?;
    let parsed_config = parse_config(&config, &id)?;
    Ok(ObservationalMemoryRecord {
        id,
        scope: row.try_get("scope")?,
        thread_id: row
            .try_get::<Option<String>, _>("threadId")?
            .filter(|value| !value.is_empty()),
        resource_id: row.try_get::<Option<String>, _>("resourceId")?.unwrap_or_default(),
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        last_observed_at: row.try_get("last_observed_at")?,
        origin_type: if origin_type.is_empty() {
            "initial".to_owned()
        } else {
            origin_type
        },
        generation_count: integer_column(row, "generationCount")?,
        active_observations: row.try_get("activeObservations")?,
        buffered_observation_chunks: json_column(&buffered_observation_chunks),
        buffered_observations: row
            .try_get::<Option<String>, _>("activeObservationsPendingUpdate")?
            .filter(|value| !value.is_empty()),
        buffered_observation_tokens: optional_integer(row, "bufferedObservationTokens")?,
        buffered_reflection: row
            .try_get::<Option<String>, _>("bufferedReflection")?
            .filter(|value| !value.is_empty()),
        buffered_reflection_tokens: optional_integer(row, "bufferedReflectionTokens")?,
        buffered_reflection_input_tokens: optional_integer(row, "bufferedReflectionInputTokens")?,
        reflected_observation_line_count: optional_integer(row, "reflectedObservationLineCount")?,
        total_tokens_observed: integer_column(row, "totalTokensObserved")?,
        observation_token_count: integer_column(row, "observationTokenCount")?,
        pending_message_tokens: integer_column(row, "pendingMessageTokens")?,
        is_reflecting: boolean_column(row, "isReflecting")?,
        is_observing: boolean_column(row, "isObserving")?,
        is_buffering_observation: boolean_column(row, "isBufferingObservation")?,
        is_buffering_reflection: boolean_column(row, "isBufferingReflection")?,
        last_buffered_at_tokens: integer_column(row, "lastBufferedAtTokens")?,
        last_buffered_at_time: row.try_get("last_buffered_at_time")?,
        config: parsed_config,
        metadata: json_column(&metadata),
        observed_message_ids: json_column(&observed_message_ids),
        observed_timezone: row
            .try_get::<Option<String>, _>("observedTimezone")?
            .filter(|value| !value.is_empty()),
        superseded_by: row.try_get("supersededBy")?,
    })
}

fn integer_column(row: &PgRow, column: &str) -> Result<i64, ControllerTurnOmError> {
    Ok(i64::from(row.try_get::<Option<i32>, _>(column)?.unwrap_or(0)))
}

fn optional_integer(row: &PgRow, column: &str) -> Result<Option<i64>, ControllerTurnOmError> {
    Ok(row
        .try_get::<Option<i32>, _>(column)?
        .filter(|value| *value != 0)
        .map(i64::from))
}

fn boolean_column(row: &PgRow, column: &str) -> Result<bool, ControllerTurnOmError> {
    Ok(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
}

fn parse_config(raw: &str, id: &str) -> Result<JsValue, ControllerTurnOmError> {
    if raw.is_empty() {
        return Ok(JsValue::Object(IndexMap::new()));
    }
    parse_js(raw)
        .ok_or_else(|| ControllerTurnOmError::InvalidJson { id: id.to_owned(), column: "config" })
}

fn json_column(value: &Option<Value>) -> Option<JsValue> {
    match value {
        Some(Value::Null) | None => None,
        Some(value) => Some(JsValue::from(value)),
    }
}

fn config_threshold(config: &JsValue, group: &str, field: &str, fallback: f64) -> f64 {
    let overridden = config
        .get("_overrides")
        .and_then(|entry| entry.get(group))
        .and_then(|entry| entry.get(field))
        .filter(|value| !matches!(value, JsValue::Null));
    let value = overridden.or_else(|| config.get(group).and_then(|entry| entry.get(field)));
    get_threshold(value, fallback)
}

fn get_threshold(value: Option<&JsValue>, fallback: f64) -> f64 {
    match value {
        Some(v @ JsValue::Number(number)) if truthy(v) => number.as_f64().unwrap_or(fallback),
        Some(v @ JsValue::Object(entries)) if truthy(v) => entries
            .get(&js_str("max"))
            .and_then(js_number)
            .unwrap_or(fallback),
        _ => fallback,
    }
}

fn get_buffered_chunks(record: &ObservationalMemoryRecord) -> Vec<JsValue> {
    match record.buffered_observation_chunks.as_ref() {
        Some(JsValue::Array(items)) => items.clone(),
        Some(JsValue::Str(units)) => match parse_js(&js_text(units)) {
            Some(JsValue::Array(items)) => items,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

fn chunk_number(chunk: &JsValue, key: &str) -> f64 {
    chunk.get(key).and_then(js_number).unwrap_or(0.0)
}

fn js_number(value: &JsValue) -> Option<f64> {
    match value {
        JsValue::Number(number) => number.as_f64(),
        _ => None,
    }
}

fn js_num(value: f64) -> JsValue {
    if value.is_finite() && value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_992.0 {
        JsValue::Number(Number::from(value as i64))
    } else {
        Number::from_f64(value).map_or(JsValue::Null, JsValue::Number)
    }
}

fn js_obj(entries: impl IntoIterator<Item = (&'static str, JsValue)>) -> JsValue {
    JsValue::Object(
        entries
            .into_iter()
            .map(|(key, value)| (js_str(key), value))
            .collect(),
    )
}