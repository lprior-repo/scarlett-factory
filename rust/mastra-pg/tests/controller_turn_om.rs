use std::error::Error;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};

use factory_turn::text_token_estimate::{
    TextTokenEstimateAnnotation, estimate_observational_memory_text_tokens,
    observational_memory_text_annotation,
};
use mastra_pg::controller_turn_messages::TurnScope;
use mastra_pg::controller_turn_om::{
    ControllerTurnOmError, OmRecordInit, first_turn_record, om_status_event,
    persist_pending_message_tokens,
};
use mastra_pg::js_json::parse_js;
use mastra_pg::js_value::{JsValue, js_stringify, js_text};
use serde_json::{Value, json};
use sqlx::{
    PgPool, Row,
    postgres::{PgConnectOptions, PgPoolOptions},
    raw_sql,
};

const THREADS_DDL: &str = include_str!("fixtures/memory_threads_ddl.sql");

const OM_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS public.mastra_observational_memory (
    id text PRIMARY KEY NOT NULL,
    "lookupKey" text NOT NULL,
    scope text NOT NULL,
    "resourceId" text,
    "threadId" text,
    "activeObservations" text NOT NULL,
    "activeObservationsPendingUpdate" text,
    "originType" text NOT NULL,
    config text NOT NULL,
    "generationCount" integer NOT NULL,
    "supersededBy" text,
    "lastObservedAt" timestamp without time zone,
    "lastReflectionAt" timestamp without time zone,
    "pendingMessageTokens" integer NOT NULL,
    "totalTokensObserved" integer NOT NULL,
    "observationTokenCount" integer NOT NULL,
    "isObserving" boolean NOT NULL,
    "isReflecting" boolean NOT NULL,
    "observedMessageIds" jsonb,
    "observedTimezone" text,
    "bufferedObservations" text,
    "bufferedObservationTokens" integer,
    "bufferedMessageIds" jsonb,
    "bufferedReflection" text,
    "bufferedReflectionTokens" integer,
    "bufferedReflectionInputTokens" integer,
    "reflectedObservationLineCount" integer,
    "bufferedObservationChunks" jsonb,
    "isBufferingObservation" boolean NOT NULL,
    "isBufferingReflection" boolean NOT NULL,
    "lastBufferedAtTokens" integer NOT NULL,
    "lastBufferedAtTime" timestamp without time zone,
    metadata jsonb,
    "createdAt" timestamp without time zone NOT NULL,
    "updatedAt" timestamp without time zone NOT NULL,
    "lastObservedAtZ" timestamp with time zone DEFAULT now(),
    "lastReflectionAtZ" timestamp with time zone DEFAULT now(),
    "lastBufferedAtTimeZ" timestamp with time zone DEFAULT now(),
    "createdAtZ" timestamp with time zone DEFAULT now(),
    "updatedAtZ" timestamp with time zone DEFAULT now()
);
"#;

const CAPTURE: &str = include_str!("../../parity/factory-live-controller-http-original.json");

const THREAD_ID: &str = "live-http-thread";
const RESOURCE_ID: &str = "local";
const FOREIGN_THREAD_ID: &str = "foreign-thread";
const FOREIGN_RESOURCE_ID: &str = "other-resource";
const FOREIGN_RECORD_ID: &str = "11111111-1111-4111-8111-111111111111";
const SCOPE: TurnScope<'static> = TurnScope {
    thread_id: THREAD_ID,
    resource_id: RESOURCE_ID,
};
const FOREIGN_SCOPE: TurnScope<'static> = TurnScope {
    thread_id: FOREIGN_THREAD_ID,
    resource_id: RESOURCE_ID,
};
const SIGNAL_ID: &str = "10b31b9d-fc82-49c6-ab9a-215ba56bc22c";
const ASSISTANT_ID: &str = "1e84430a-56c0-4551-ac4a-0e4e34d1754f";
const CAPTURE_RECORD_ID: &str = "2a5f9d2c-395a-40dc-b5a2-55af715b67b6";
const MISSING_RECORD_ID: &str = "00000000-0000-4000-8000-000000000000";

const TOKENS_PER_MESSAGE: f64 = 3.8;
const TOKENS_PER_CONVERSATION: usize = 24;

static DB_SEQ: AtomicUsize = AtomicUsize::new(0);

fn admin_url() -> Result<String, Box<dyn Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL").unwrap_or_default();
    assert!(
        !url.is_empty(),
        "SCARLETT_PG_TEST_URL must name a disposable local PostgreSQL lab"
    );
    let options = PgConnectOptions::from_str(&url)?;
    let host = options.get_host();
    assert!(
        host == "127.0.0.1" || host == "localhost",
        "SCARLETT_PG_TEST_URL must be a local disposable lab, got {url}"
    );
    Ok(url)
}

async fn fresh_pool() -> Result<PgPool, Box<dyn Error>> {
    let admin_url = admin_url()?;
    let (base, _) = admin_url
        .rsplit_once('/')
        .ok_or("SCARLETT_PG_TEST_URL must be a postgres URL")?;
    let database = format!(
        "scoped_turn_om_{}_{}",
        std::process::id(),
        DB_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await?;
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{database}\""))
        .execute(&admin)
        .await?;
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&admin)
        .await?;
    drop(admin);
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&format!("{base}/{database}"))
        .await?;
    raw_sql(THREADS_DDL).execute(&pool).await?;
    raw_sql(OM_DDL).execute(&pool).await?;
    Ok(pool)
}

async fn seed_thread(pool: &PgPool, thread_id: &str, resource_id: &str) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.mastra_threads (id, "resourceId", title, "createdAt", "updatedAt")
           VALUES ($1, $2, '', now(), now())"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_foreign_record(
    pool: &PgPool,
    id: &str,
    lookup_key: &str,
    thread_id: &str,
    resource_id: &str,
    generation_count: i32,
    superseded_by: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.mastra_observational_memory (
               id, "lookupKey", scope, "threadId", "resourceId",
               "activeObservations", "originType", config, "generationCount",
               "supersededBy", "pendingMessageTokens", "totalTokensObserved",
               "observationTokenCount", "isObserving", "isReflecting",
               "isBufferingObservation", "isBufferingReflection",
               "lastBufferedAtTokens", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'thread', $3, $4, '', 'foreign', '{}', $5, $6, 0, 0, 0,
                     false, false, false, false, 0, now(), now())"#,
    )
    .bind(id)
    .bind(lookup_key)
    .bind(thread_id)
    .bind(resource_id)
    .bind(generation_count)
    .bind(superseded_by)
    .execute(pool)
    .await?;
    Ok(())
}

fn defaults_config() -> Value {
    json!({
        "observation": {
            "model": "google/gemini-2.5-flash",
            "messageTokens": 30000,
            "modelSettings": { "temperature": 0.3, "maxOutputTokens": 100000 },
            "providerOptions": { "google": { "thinkingConfig": { "thinkingBudget": 215 } } },
            "maxTokensPerBatch": 10000,
            "observeAttachments": ["image/*", "application/pdf"],
            "bufferTokens": 0.2,
            "bufferActivation": 0.8
        },
        "reflection": {
            "model": "google/gemini-2.5-flash",
            "observationTokens": 40000,
            "modelSettings": { "temperature": 0, "maxOutputTokens": 100000 },
            "providerOptions": { "google": { "thinkingConfig": { "thinkingBudget": 1024 } } },
            "bufferActivation": 0.5
        }
    })
}

fn record_init<'a>(config: &'a Value) -> OmRecordInit<'a> {
    OmRecordInit {
        scope: "thread",
        config,
        observed_timezone: "",
    }
}

fn capture() -> Result<Value, Box<dyn Error>> {
    Ok(serde_json::from_str(CAPTURE)?)
}

fn om_status_frame(capture: &Value) -> Result<&Value, Box<dyn Error>> {
    capture["frames"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|frame| frame["type"].as_str() == Some("om_status"))
        .ok_or_else(|| "om_status frame missing from capture".into())
}

fn transcript_message<'a>(
    capture: &'a Value,
    id: &'a str,
) -> Result<&'a Value, Box<dyn Error>> {
    capture["transcript"]["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|message| message["id"].as_str() == Some(id))
        .ok_or_else(|| format!("transcript message {id} missing from capture").into())
}

fn text_part_annotation(message: &Value) -> Result<(&str, &Value), Box<dyn Error>> {
    let part = message["content"]["parts"]
        .as_array()
        .and_then(|parts| parts.first())
        .ok_or("text part missing from message")?;
    let text = part["text"]
        .as_str()
        .ok_or("text part text missing from message")?;
    let annotation = &part["providerMetadata"]["mastra"]["tokenEstimate"];
    Ok((text, annotation))
}

fn assert_annotation_matches(
    annotation: &TextTokenEstimateAnnotation,
    stored: &Value,
    label: &str,
) -> Result<(), Box<dyn Error>> {
    assert_eq!(
        annotation.v as i64,
        stored["v"].as_i64().ok_or("stored estimate version missing")?,
        "{label} estimate version"
    );
    assert_eq!(
        annotation.source,
        stored["source"].as_str().ok_or("stored estimate source missing")?,
        "{label} estimate source"
    );
    assert_eq!(
        annotation.key,
        stored["key"].as_str().ok_or("stored estimate key missing")?,
        "{label} estimate key"
    );
    assert_eq!(
        annotation.tokens as i64,
        stored["tokens"].as_i64().ok_or("stored estimate tokens missing")?,
        "{label} estimate tokens"
    );
    Ok(())
}

fn round_js(value: f64) -> usize {
    (value + 0.5).floor() as usize
}

fn measured_pending_tokens(capture: &Value) -> Result<usize, Box<dyn Error>> {
    let message = transcript_message(capture, SIGNAL_ID)?;
    let role = message["role"].as_str().ok_or("signal role missing")?;
    let (text, stored_annotation) = text_part_annotation(message)?;
    let annotation = observational_memory_text_annotation(text)?;
    assert_annotation_matches(&annotation, stored_annotation, "signal")?;
    let role_tokens = estimate_observational_memory_text_tokens(role)?;
    assert_eq!(role_tokens, 1, "signal role token estimate");
    let payload = role_tokens as f64 + TOKENS_PER_MESSAGE + annotation.tokens as f64;
    Ok(TOKENS_PER_CONVERSATION + round_js(payload))
}

fn js_to_value(value: &JsValue) -> Value {
    match value {
        JsValue::Null => Value::Null,
        JsValue::Bool(flag) => Value::Bool(*flag),
        JsValue::Number(number) => Value::Number(number.clone()),
        JsValue::Str(units) => Value::String(js_text(units)),
        JsValue::Array(items) => Value::Array(items.iter().map(js_to_value).collect()),
        JsValue::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, value)| (js_text(key), js_to_value(value)))
                .collect(),
        ),
    }
}

async fn row_value_i64(pool: &PgPool, id: &str, column: &str) -> Result<i64, Box<dyn Error>> {
    let sql = format!("SELECT \"{column}\" FROM public.mastra_observational_memory WHERE id = $1");
    let row = sqlx::query(&sql).bind(id).fetch_one(pool).await?;
    Ok(i64::from(row.try_get::<i32, _>(column)?))
}

async fn row_updated_at(pool: &PgPool, id: &str) -> Result<String, Box<dyn Error>> {
    let row = sqlx::query(
        r#"SELECT to_char("updatedAt", 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS updated_at
             FROM public.mastra_observational_memory WHERE id = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(row.try_get::<String, _>("updated_at")?)
}

async fn row_count(pool: &PgPool, lookup_key: &str) -> Result<i64, Box<dyn Error>> {
    let row = sqlx::query(
        r#"SELECT count(*)::bigint AS total FROM public.mastra_observational_memory WHERE "lookupKey" = $1"#,
    )
    .bind(lookup_key)
    .fetch_one(pool)
    .await?;
    Ok(row.try_get::<i64, _>("total")?)
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn first_turn_record_binds_the_exact_scope_and_preserves_foreign_records() -> Result<(), Box<dyn Error>>
{
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    seed_thread(&pool, FOREIGN_THREAD_ID, RESOURCE_ID).await?;
    let config = defaults_config();
    let foreign = first_turn_record(&pool, FOREIGN_SCOPE, &record_init(&config)).await?;
    persist_pending_message_tokens(&pool, FOREIGN_SCOPE, &foreign.id, 7).await?;
    let foreign_updated_at = row_updated_at(&pool, &foreign.id).await?;

    let record = first_turn_record(&pool, SCOPE, &record_init(&config)).await?;
    assert_eq!(record.id.len(), 36, "fresh record id is a UUID");
    assert_eq!(&record.id[14..15], "4", "fresh record id is version 4");
    assert_ne!(record.id, CAPTURE_RECORD_ID, "fresh record id differs from capture");
    assert_eq!(record.lookup_key(), "thread:live-http-thread", "record binds the thread key");
    assert_eq!(record.thread_id.as_deref(), Some(THREAD_ID), "record binds the thread");
    assert_eq!(record.resource_id, RESOURCE_ID, "record binds the resource");
    assert_eq!(record.scope, "thread", "record scope");
    assert_eq!(record.origin_type, "initial", "record origin type");
    assert_eq!(record.generation_count, 0, "record generation count");
    assert_eq!(record.pending_message_tokens, 0, "record pending tokens");
    assert_eq!(record.observation_token_count, 0, "record observation tokens");
    assert_eq!(record.total_tokens_observed, 0, "record total observed tokens");
    assert!(
        !record.is_observing
            && !record.is_reflecting
            && !record.is_buffering_observation
            && !record.is_buffering_reflection,
        "record buffering flags"
    );
    assert!(
        record.last_observed_at.is_none()
            && record.superseded_by.is_none()
            && record.observed_timezone.is_none()
            && record.buffered_observations.is_none()
            && record.buffered_reflection.is_none(),
        "record optional fields"
    );
    assert_eq!(js_to_value(&record.config), config, "record config round-trips");

    let row = sqlx::query(
        r#"SELECT "lookupKey", scope, "threadId", "resourceId", config, "pendingMessageTokens"
           FROM public.mastra_observational_memory WHERE id = $1"#,
    )
    .bind(&record.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        row.try_get::<String, _>("lookupKey")?,
        "thread:live-http-thread",
        "stored lookup key"
    );
    assert_eq!(row.try_get::<String, _>("scope")?, "thread", "stored scope");
    assert_eq!(
        row.try_get::<Option<String>, _>("threadId")?.as_deref(),
        Some(THREAD_ID),
        "stored thread id"
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("resourceId")?.as_deref(),
        Some(RESOURCE_ID),
        "stored resource id"
    );
    let stored_config: String = row.try_get("config")?;
    assert_eq!(
        parse_js(&stored_config).map(|value| js_to_value(&value)),
        Some(config.clone()),
        "stored config matches the defaults snapshot"
    );
    assert_eq!(row.try_get::<i32, _>("pendingMessageTokens")?, 0, "stored pending tokens");

    assert_eq!(
        row_updated_at(&pool, &foreign.id).await?,
        foreign_updated_at,
        "foreign record untouched by the scoped init"
    );
    assert_eq!(
        row_value_i64(&pool, &foreign.id, "pendingMessageTokens").await?,
        7,
        "foreign record pending tokens untouched"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn first_turn_record_reuses_the_live_record() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let config = defaults_config();
    let first = first_turn_record(&pool, SCOPE, &record_init(&config)).await?;
    let updated_before = row_updated_at(&pool, &first.id).await?;
    let second = first_turn_record(&pool, SCOPE, &record_init(&config)).await?;
    assert_eq!(second.id, first.id, "second init reuses the live record");
    assert_eq!(
        row_count(&pool, "thread:live-http-thread").await?,
        1,
        "one record per lookup key"
    );
    assert_eq!(
        row_updated_at(&pool, &second.id).await?,
        updated_before,
        "reuse does not rewrite the record"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn first_turn_record_serializes_concurrent_joins() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let config = defaults_config();
    let init_left = record_init(&config);
    let init_right = record_init(&config);
    let (left, right) = tokio::join!(
        first_turn_record(&pool, SCOPE, &init_left),
        first_turn_record(&pool, SCOPE, &init_right),
    );
    assert_eq!(left?.id, right?.id, "concurrent joins share one record");
    assert_eq!(
        row_count(&pool, "thread:live-http-thread").await?,
        1,
        "concurrent joins create one record"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn om_status_event_matches_the_capture_frame() -> Result<(), Box<dyn Error>> {
    let capture = capture()?;
    let frame = om_status_frame(&capture)?;
    let measured = measured_pending_tokens(&capture)?;
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let config = defaults_config();
    let record = first_turn_record(&pool, SCOPE, &record_init(&config)).await?;
    persist_pending_message_tokens(&pool, SCOPE, &record.id, measured as i64).await?;
    let record = first_turn_record(&pool, SCOPE, &record_init(&config)).await?;
    assert_eq!(
        record.pending_message_tokens,
        measured as i64,
        "persisted pending tokens land on the live record"
    );

    let event = om_status_event(&record, THREAD_ID);
    let mut expected = frame.clone();
    expected["recordId"] = Value::String(record.id.clone());
    assert_eq!(js_to_value(&event), expected, "om_status event matches the capture frame");
    assert_eq!(
        js_stringify(&event),
        serde_json::to_string(&expected)?,
        "om_status key order matches the capture frame"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn measured_pending_tokens_match_the_pinned_estimator() -> Result<(), Box<dyn Error>> {
    let capture = capture()?;
    let frame = om_status_frame(&capture)?;
    let signal = transcript_message(&capture, SIGNAL_ID)?;
    let (signal_text, signal_stored) = text_part_annotation(signal)?;
    let signal_annotation = observational_memory_text_annotation(signal_text)?;
    assert_annotation_matches(&signal_annotation, signal_stored, "signal")?;
    let assistant = transcript_message(&capture, ASSISTANT_ID)?;
    let (assistant_text, assistant_stored) = text_part_annotation(assistant)?;
    let assistant_annotation = observational_memory_text_annotation(assistant_text)?;
    assert_annotation_matches(&assistant_annotation, assistant_stored, "assistant")?;
    assert_eq!(
        estimate_observational_memory_text_tokens("signal")?,
        1,
        "signal role token estimate"
    );
    assert_eq!(
        measured_pending_tokens(&capture)?,
        frame["windows"]["active"]["messages"]["tokens"]
            .as_u64()
            .ok_or("frame token count missing")? as usize,
        "measured pending tokens match the capture frame"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn pending_message_tokens_land_at_the_durable_record() -> Result<(), Box<dyn Error>> {
    let capture = capture()?;
    let measured = measured_pending_tokens(&capture)?;
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let config = defaults_config();
    let record = first_turn_record(&pool, SCOPE, &record_init(&config)).await?;
    assert_eq!(
        row_value_i64(&pool, &record.id, "pendingMessageTokens").await?,
        0,
        "durable pending tokens start at zero"
    );
    persist_pending_message_tokens(&pool, SCOPE, &record.id, measured as i64).await?;
    assert_eq!(
        row_value_i64(&pool, &record.id, "pendingMessageTokens").await?,
        measured as i64,
        "durable pending tokens land on the record"
    );
    let reread = first_turn_record(&pool, SCOPE, &record_init(&config)).await?;
    assert_eq!(reread.id, record.id, "reread returns the live record");
    assert_eq!(
        reread.pending_message_tokens,
        measured as i64,
        "reread carries the persisted count"
    );
    let missing = persist_pending_message_tokens(&pool, SCOPE, MISSING_RECORD_ID, 1).await;
    assert!(
        matches!(missing, Err(ControllerTurnOmError::RecordNotFound { .. })),
        "missing record raises RecordNotFound, got {missing:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn same_lookup_key_different_resource_is_refused() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let config = defaults_config();
    seed_foreign_record(
        &pool,
        FOREIGN_RECORD_ID,
        "thread:live-http-thread",
        THREAD_ID,
        FOREIGN_RESOURCE_ID,
        0,
        None,
    )
    .await?;

    let refused = first_turn_record(&pool, SCOPE, &record_init(&config)).await;
    assert!(
        matches!(
            refused,
            Err(ControllerTurnOmError::RecordScopeMismatch { ref record_id, .. })
                if record_id == FOREIGN_RECORD_ID
        ),
        "foreign collision is refused with a typed scope error, got {refused:?}"
    );
    assert_eq!(
        row_count(&pool, "thread:live-http-thread").await?,
        1,
        "the foreign collision is neither reused nor supplemented"
    );
    assert_eq!(
        row_value_i64(&pool, FOREIGN_RECORD_ID, "pendingMessageTokens").await?,
        0,
        "foreign collision stays untouched"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn stale_foreign_head_is_refused() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let config = defaults_config();
    let ours = first_turn_record(&pool, SCOPE, &record_init(&config)).await?;
    seed_foreign_record(
        &pool,
        FOREIGN_RECORD_ID,
        "thread:live-http-thread",
        THREAD_ID,
        FOREIGN_RESOURCE_ID,
        1,
        None,
    )
    .await?;
    sqlx::query(
        r#"UPDATE public.mastra_observational_memory
           SET "supersededBy" = $1 WHERE id = $2"#,
    )
    .bind(FOREIGN_RECORD_ID)
    .bind(&ours.id)
    .execute(&pool)
    .await?;

    let refused = persist_pending_message_tokens(&pool, SCOPE, &ours.id, 5).await;
    assert!(
        matches!(
            refused,
            Err(ControllerTurnOmError::RecordScopeMismatch { ref record_id, .. })
                if record_id == FOREIGN_RECORD_ID
        ),
        "stale foreign head is refused with a typed scope error, got {refused:?}"
    );
    assert_eq!(
        row_value_i64(&pool, FOREIGN_RECORD_ID, "pendingMessageTokens").await?,
        0,
        "the foreign head never receives the scoped update"
    );
    assert_eq!(
        row_value_i64(&pool, &ours.id, "pendingMessageTokens").await?,
        0,
        "the scoped record keeps its pending count"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn nonexistent_thread_is_refused() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    let config = defaults_config();
    let refused = first_turn_record(&pool, SCOPE, &record_init(&config)).await;
    assert!(
        matches!(
            refused,
            Err(ControllerTurnOmError::ThreadNotFound { ref thread_id, .. })
                if thread_id == THREAD_ID
        ),
        "missing thread is refused, got {refused:?}"
    );
    assert_eq!(
        row_count(&pool, "thread:live-http-thread").await?,
        0,
        "no record is inserted without an owned thread"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn foreign_thread_is_refused() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, FOREIGN_THREAD_ID, RESOURCE_ID).await?;
    let config = defaults_config();
    let refused = first_turn_record(&pool, SCOPE, &record_init(&config)).await;
    assert!(
        matches!(
            refused,
            Err(ControllerTurnOmError::ThreadNotFound { ref thread_id, .. })
                if thread_id == THREAD_ID
        ),
        "a foreign thread does not own the scoped record, got {refused:?}"
    );
    assert_eq!(
        row_count(&pool, "thread:foreign-thread").await?,
        0,
        "the foreign thread creates no record of its own"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn thread_resource_mismatch_is_refused() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, FOREIGN_RESOURCE_ID).await?;
    let config = defaults_config();
    let refused = first_turn_record(&pool, SCOPE, &record_init(&config)).await;
    assert!(
        matches!(
            refused,
            Err(ControllerTurnOmError::ThreadResourceMismatch { ref thread_id, ref resource_id, .. })
                if thread_id == THREAD_ID && resource_id == FOREIGN_RESOURCE_ID
        ),
        "a thread owned by another resource is refused, got {refused:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn empty_scope_is_refused() -> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    let config = defaults_config();
    let empty_thread = TurnScope { thread_id: "", resource_id: RESOURCE_ID };
    let refused = first_turn_record(&pool, empty_thread, &record_init(&config)).await;
    assert!(
        matches!(refused, Err(ControllerTurnOmError::ScopeRequired)),
        "empty thread scope is refused, got {refused:?}"
    );
    let empty_resource = TurnScope { thread_id: THREAD_ID, resource_id: "" };
    let refused = first_turn_record(&pool, empty_resource, &record_init(&config)).await;
    assert!(
        matches!(refused, Err(ControllerTurnOmError::ScopeRequired)),
        "empty resource scope is refused, got {refused:?}"
    );
    Ok(())
}