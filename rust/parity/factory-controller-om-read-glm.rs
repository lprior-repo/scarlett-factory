use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row, postgres::PgRow};

use super::{
    Original, ProjectReads, Registry, controller_not_found, native_json, original,
    plain_loopback_request, session_not_started,
};
use crate::units::{
    factory_session_model_policy as model_context,
    factory_session_reads::{guarded_session_resource_with_live, reaches_resource},
    hono_decode_component,
};

const RECORD_SQL: &str = r#"
    SELECT id, scope, "threadId", "resourceId", "originType", "generationCount",
           "activeObservations", "activeObservationsPendingUpdate",
           "bufferedObservationChunks", "bufferedObservationTokens",
           "bufferedReflection", "bufferedReflectionTokens", "bufferedReflectionInputTokens",
           "reflectedObservationLineCount", "totalTokensObserved", "observationTokenCount",
           "pendingMessageTokens", "isReflecting", "isObserving",
           "isBufferingObservation", "isBufferingReflection", "lastBufferedAtTokens",
           config, metadata, "observedMessageIds", "observedTimezone", "supersededBy",
           to_char("lastObservedAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS last_observed_at,
           to_char("lastBufferedAtTime", 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS last_buffered_at_time,
           to_char("createdAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at,
           to_char("updatedAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS updated_at
    FROM public.mastra_observational_memory
    WHERE "lookupKey" = $1
    ORDER BY "generationCount" DESC, "createdAt" ASC, id ASC
    LIMIT 1
"#;

const LOCAL: &str = "local";

const THREAD_RESOURCE_SQL: &str =
    r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1 AND "resourceId" IS NOT NULL"#;

const OWN_THREAD_SQL: &str = r#"SELECT id FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#;

const LATEST_THREAD_SQL: &str = r#"SELECT id FROM mastra_threads WHERE "resourceId" = $1
    AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
    ORDER BY "updatedAt" DESC, id DESC LIMIT 1"#;

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error("observational memory record stores invalid JSON in {0}")]
    InvalidJson(&'static str),
}

pub(super) async fn handle(
    original_state: Original,
    storage: &ProjectReads,
    registry: &Registry,
    live_thread: Option<String>,
    controller_id: &str,
    session_id: &str,
    request: Request,
) -> Response {
    if !matches!(original_state, Original::Disabled) {
        return original::proxy(State(original_state), request).await;
    }
    let headers = request.headers().clone();
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    let controller_id = hono_decode_component(controller_id);
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            &headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let live_resource = registry.resource_for(&session_id).await;
    let integrations = integrations(storage);
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) => resource,
        Ok(None) => return denied(&storage.pool, &session_id, integrations, &headers).await,
        Err(error) => return failed(error.into(), &headers),
    };
    let thread = match bound_thread(&storage.pool, &session_id, &resource, live_thread).await {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                &headers,
            );
        }
        Err(error) => return failed(error, &headers),
    };
    authorised_read(
        &storage.pool,
        integrations,
        &session_id,
        &resource,
        &thread,
        &headers,
    )
    .await
}

async fn authorised_read(
    pool: &PgPool,
    integrations: &'static [&'static str],
    session_id: &str,
    resource: &str,
    thread: &str,
    headers: &HeaderMap,
) -> Response {
    let address = model_context::Address {
        session: session_id,
        resource,
        thread,
    };
    match model_context::check_authority(pool, LOCAL, address, integrations).await {
        Ok(Ok(())) => {}
        Ok(Err(denial)) => return denied_policy(denial, headers),
        Err(error) => return failed(error.into(), headers),
    }
    match read(pool, &format!("thread:{thread}")).await {
        Ok(record) => native_json(StatusCode::OK, body(record), headers),
        Err(error) => failed(error, headers),
    }
}

async fn bound_thread(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    live_thread: Option<String>,
) -> Result<Option<String>, ReadError> {
    if let Some(thread) = live_thread {
        return Ok(Some(thread));
    }
    let own = sqlx::query_scalar::<_, Option<String>>(OWN_THREAD_SQL)
        .bind(session_id)
        .bind(resource)
        .fetch_optional(pool)
        .await?
        .flatten();
    if own.is_some() {
        return Ok(Some(session_id.to_owned()));
    }
    let latest = sqlx::query_scalar::<_, Option<String>>(LATEST_THREAD_SQL)
        .bind(resource)
        .fetch_optional(pool)
        .await?
        .flatten();
    Ok(latest)
}

async fn denied(
    pool: &PgPool,
    session_id: &str,
    integrations: &'static [&'static str],
    headers: &HeaderMap,
) -> Response {
    let thread_resource = match sqlx::query_scalar::<_, Option<String>>(THREAD_RESOURCE_SQL)
        .bind(session_id)
        .fetch_optional(pool)
        .await
    {
        Ok(row) => row.flatten(),
        Err(error) => return failed(error.into(), headers),
    };
    let reachable = match thread_resource {
        Some(resource) => match reaches_resource(pool, &resource, integrations).await {
            Ok(reachable) => reachable,
            Err(error) => return failed(error.into(), headers),
        },
        None => false,
    };
    if reachable {
        return native_json(
            StatusCode::NOT_FOUND,
            session_not_started(session_id),
            headers,
        );
    }
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Session not found"}),
        headers,
    )
}

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"][..]
    } else {
        &["github"][..]
    }
}

fn body(record: Option<Value>) -> Value {
    match record {
        Some(record) => Map::from_iter([("record".to_owned(), record)]).into(),
        None => Value::Object(Map::new()),
    }
}

async fn read(pool: &PgPool, lookup_key: &str) -> Result<Option<Value>, ReadError> {
    let row = sqlx::query(RECORD_SQL)
        .bind(lookup_key)
        .fetch_optional(pool)
        .await?;
    row.map(|row| project(&row)).transpose()
}

fn project(row: &PgRow) -> Result<Value, ReadError> {
    let text = |column: &'static str| row.try_get::<Option<String>, _>(column);
    let number = |column: &'static str| {
        row.try_get::<Option<i32>, _>(column)
            .map(|value| value.filter(|value| *value != 0))
    };
    let flag = |column: &'static str| row.try_get::<Option<bool>, _>(column);
    let json = |column: &'static str| -> Result<Option<Value>, ReadError> {
        match row.try_get::<Option<serde_json::Value>, _>(column)? {
            Some(Value::String(raw)) => parsed(&raw, column).map(Some),
            value => Ok(value),
        }
    };
    let mut record = Map::with_capacity(32);
    identity(&mut record, row, &text)?;
    counters(&mut record, &number, &flag)?;
    state(&mut record, &text, &json)?;
    Ok(Value::Object(record))
}

fn identity(
    record: &mut Map<String, Value>,
    row: &PgRow,
    text: &dyn Fn(&'static str) -> Result<Option<String>, sqlx::Error>,
) -> Result<(), ReadError> {
    record.insert(
        "id".to_owned(),
        json!(text("id")?.ok_or_else(|| missing("id"))?),
    );
    record.insert(
        "scope".to_owned(),
        json!(text("scope")?.ok_or_else(|| missing("scope"))?),
    );
    record.insert(
        "threadId".to_owned(),
        text("threadId")?
            .filter(|value| !value.is_empty())
            .map_or(Value::Null, |value| json!(value)),
    );
    record.insert(
        "resourceId".to_owned(),
        json!(text("resourceId")?.ok_or_else(|| missing("resourceId"))?),
    );
    record.insert(
        "createdAt".to_owned(),
        json!(text("created_at")?.ok_or_else(|| missing("createdAtZ"))?),
    );
    record.insert(
        "updatedAt".to_owned(),
        json!(text("updated_at")?.ok_or_else(|| missing("updatedAtZ"))?),
    );
    if let Some(value) = text("last_observed_at")? {
        record.insert("lastObservedAt".to_owned(), json!(value));
    }
    record.insert(
        "originType".to_owned(),
        json!(match non_empty(text("originType")?) {
            Some(value) => value,
            None => "initial".to_owned(),
        }),
    );
    record.insert(
        "activeObservations".to_owned(),
        json!(row_text(row, "activeObservations")?),
    );
    Ok(())
}

fn counters(
    record: &mut Map<String, Value>,
    number: &dyn Fn(&'static str) -> Result<Option<i32>, sqlx::Error>,
    flag: &dyn Fn(&'static str) -> Result<Option<bool>, sqlx::Error>,
) -> Result<(), ReadError> {
    record.insert(
        "generationCount".to_owned(),
        json!(number("generationCount")?.map_or(0, |value| value)),
    );
    if let Some(value) = number("bufferedObservationTokens")? {
        record.insert("bufferedObservationTokens".to_owned(), json!(value));
    }
    if let Some(value) = number("bufferedReflectionTokens")? {
        record.insert("bufferedReflectionTokens".to_owned(), json!(value));
    }
    if let Some(value) = number("bufferedReflectionInputTokens")? {
        record.insert("bufferedReflectionInputTokens".to_owned(), json!(value));
    }
    if let Some(value) = number("reflectedObservationLineCount")? {
        record.insert("reflectedObservationLineCount".to_owned(), json!(value));
    }
    record.insert(
        "totalTokensObserved".to_owned(),
        json!(number("totalTokensObserved")?.map_or(0, |value| value)),
    );
    record.insert(
        "observationTokenCount".to_owned(),
        json!(number("observationTokenCount")?.map_or(0, |value| value)),
    );
    record.insert(
        "pendingMessageTokens".to_owned(),
        json!(number("pendingMessageTokens")?.map_or(0, |value| value)),
    );
    record.insert(
        "isReflecting".to_owned(),
        json!(flag("isReflecting")?.is_some_and(|value| value)),
    );
    record.insert(
        "isObserving".to_owned(),
        json!(flag("isObserving")?.is_some_and(|value| value)),
    );
    record.insert(
        "isBufferingObservation".to_owned(),
        json!(flag("isBufferingObservation")?.is_some_and(|value| value)),
    );
    record.insert(
        "isBufferingReflection".to_owned(),
        json!(flag("isBufferingReflection")?.is_some_and(|value| value)),
    );
    record.insert(
        "lastBufferedAtTokens".to_owned(),
        json!(number("lastBufferedAtTokens")?.map_or(0, |value| value)),
    );
    Ok(())
}

fn state(
    record: &mut Map<String, Value>,
    text: &dyn Fn(&'static str) -> Result<Option<String>, sqlx::Error>,
    json: &dyn Fn(&'static str) -> Result<Option<Value>, ReadError>,
) -> Result<(), ReadError> {
    if let Some(value) = json("bufferedObservationChunks")? {
        record.insert("bufferedObservationChunks".to_owned(), value);
    }
    if let Some(value) = text("activeObservationsPendingUpdate")?.filter(|value| !value.is_empty())
    {
        record.insert("bufferedObservations".to_owned(), json!(value));
    }
    if let Some(value) = text("bufferedReflection")?.filter(|value| !value.is_empty()) {
        record.insert("bufferedReflection".to_owned(), json!(value));
    }
    record.insert(
        "lastBufferedAtTime".to_owned(),
        text("last_buffered_at_time")?.map_or(Value::Null, |value| json!(value)),
    );
    let config = text("config")?
        .filter(|raw| !raw.is_empty())
        .map_or(Ok(Value::Object(Map::new())), |raw| parsed(&raw, "config"))?;
    record.insert("config".to_owned(), config);
    if let Some(value) = json("metadata")? {
        record.insert("metadata".to_owned(), value);
    }
    if let Some(value) = json("observedMessageIds")? {
        record.insert("observedMessageIds".to_owned(), value);
    }
    if let Some(value) = text("observedTimezone")?.filter(|value| !value.is_empty()) {
        record.insert("observedTimezone".to_owned(), json!(value));
    }
    record.insert(
        "supersededBy".to_owned(),
        text("supersededBy")?.map_or(Value::Null, |value| json!(value)),
    );
    Ok(())
}

fn row_text(row: &PgRow, column: &'static str) -> Result<String, sqlx::Error> {
    row.try_get(column)
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

fn missing(column: &'static str) -> ReadError {
    sqlx::Error::ColumnNotFound(column.to_owned()).into()
}

fn parsed(raw: &str, column: &'static str) -> Result<Value, ReadError> {
    serde_json::from_str(raw).map_err(|_| ReadError::InvalidJson(column))
}

fn denied_policy(denial: model_context::PolicyDenial, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":denial.to_string()}),
        headers,
    )
}

fn failed(error: ReadError, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller OM record storage failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading controller OM record"}),
        headers,
    )
}
