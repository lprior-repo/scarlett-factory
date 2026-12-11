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
    hono_decode_component, hono_query_pairs,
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

const REMOVED_SCOPE: &str = "sessionScope was removed; address the session by sessionId";

const VALID_MODE_IDS: [&str; 1] = ["build"];

const META_SQL: &str = "SELECT metadata FROM mastra_threads WHERE id = $1";

const TASK_STATE_SQL: &str =
    "SELECT value FROM mastra_thread_state WHERE \"threadId\" = $1 AND \"type\" = $2";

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

#[allow(dead_code)]
#[derive(Debug, serde::Deserialize)]
struct TaskSnapshot {
    id: String,
    content: String,
    status: String,
    #[serde(rename = "activeForm")]
    active_form: String,
}

pub(super) async fn handle_overview(
    original_state: Original,
    storage: &ProjectReads,
    registry: &Registry,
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
    let session_id = hono_decode_component(session_id);
    let pairs = hono_query_pairs(&request);
    let mut issues = Vec::new();
    if pairs.iter().any(|(key, _)| key == "sessionScope") {
        issues.push(json!({"field":"sessionScope","message":REMOVED_SCOPE}));
    }
    let thread_ids: Vec<&str> = pairs
        .iter()
        .filter(|(key, _)| key == "threadId")
        .map(|(_, value)| value.as_ref())
        .collect();
    let requested_thread = match thread_ids.len() {
        0 => None,
        1 => Some(thread_ids[0].to_owned()),
        _ => {
            issues.push(json!({
                "field":"threadId",
                "message":"Invalid input: expected string, received array"
            }));
            None
        }
    };
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid query parameters","issues":issues}),
            &headers,
        );
    }
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            &headers,
        );
    }
    let _ = registry.resume(storage, &session_id).await;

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
    let live_thread = registry.thread_for(&session_id).await;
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
    let stored_metadata: Result<Option<Option<Value>>, sqlx::Error> = sqlx::query_scalar(META_SQL)
        .bind(&thread)
        .fetch_optional(&storage.pool)
        .await;
    let metadata = match stored_metadata {
        Ok(row) => row.flatten(),
        Err(error) => return storage_failure(error, &headers),
    };
    let metadata = metadata
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let model_id =
        migrated_model_id(&metadata, "build").unwrap_or_else(|| registry.build_model.clone());
    let thread_id = requested_thread.clone().unwrap_or_else(|| thread.clone());
    if let Some(requested) = requested_thread.as_deref()
        && !requested.is_empty()
    {
        let stored_thread: Result<Option<Option<String>>, sqlx::Error> =
            sqlx::query_scalar(OWN_THREAD_SQL)
                .bind(requested)
                .bind(&resource)
                .fetch_optional(&storage.pool)
                .await;
        let known = match stored_thread {
            Ok(row) => row.flatten(),
            Err(error) => return storage_failure(error, &headers),
        };
        if known.is_none() {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("thread \"{requested}\" not found")}),
                &headers,
            );
        }
    }
    let tasks = match overview_tasks(&storage.pool, &thread_id).await {
        Ok(tasks) => tasks,
        Err(error) => return storage_failure(error, &headers),
    };
    let om_progress = json!({
        "status":"idle",
        "pendingTokens":0,
        "threshold":metadata.get("observationThreshold").and_then(Value::as_u64).unwrap_or(30_000),
        "thresholdPercent":0,
        "observationTokens":0,
        "reflectionThreshold":metadata.get("reflectionThreshold").and_then(Value::as_u64).unwrap_or(40_000),
        "reflectionThresholdPercent":0,
        "projectedMessageRemoval":0,
        "projectedReflectionSavings":0
    });
    let token_usage = json!({
        "promptTokens":0,
        "completionTokens":0,
        "totalTokens":0,
        "cachedInputTokens":0,
        "cacheCreationInputTokens":0
    });
    let mut body = Map::with_capacity(11);
    body.insert("controllerId".to_owned(), json!(controller_id));
    body.insert("sessionId".to_owned(), json!(session_id));
    body.insert("resourceId".to_owned(), json!(resource));
    body.insert("threadId".to_owned(), json!(thread_id));
    body.insert("modeId".to_owned(), json!("build"));
    body.insert("modelId".to_owned(), json!(model_id));
    body.insert("running".to_owned(), json!(false));
    body.insert("tasks".to_owned(), tasks);
    body.insert("omProgress".to_owned(), om_progress);
    body.insert("tokenUsage".to_owned(), token_usage);
    body.insert("settings".to_owned(), overview_settings(&metadata));
    native_json(StatusCode::OK, Value::Object(body), &headers)
}

async fn overview_tasks(pool: &PgPool, thread_id: &str) -> Result<Value, sqlx::Error> {
    if thread_id.is_empty() {
        return Ok(Value::Array(Vec::new()));
    }
    let stored: Option<Value> = sqlx::query_scalar(TASK_STATE_SQL)
        .bind(thread_id)
        .bind("task")
        .fetch_optional(pool)
        .await?
        .flatten();
    let valid = stored.as_ref().is_some_and(|value| {
        serde_json::from_value::<Vec<TaskSnapshot>>(value.clone()).is_ok_and(|tasks| {
            tasks.iter().all(|task| {
                matches!(
                    task.status.as_str(),
                    "pending" | "in_progress" | "completed"
                )
            })
        })
    });
    match stored {
        Some(value) if valid => Ok(value),
        _ => Ok(Value::Array(Vec::new())),
    }
}

fn overview_settings(metadata: &Map<String, Value>) -> Value {
    let thinking_level = metadata
        .get("thinkingLevel")
        .and_then(Value::as_str)
        .filter(|level| matches!(*level, "off" | "low" | "medium" | "high" | "xhigh" | "max"))
        .map(str::to_owned);
    let notifications = metadata
        .get("notifications")
        .and_then(Value::as_str)
        .filter(|value| matches!(*value, "off" | "bell" | "system" | "both"))
        .map_or_else(|| "off".to_owned(), str::to_owned);
    let mut settings = Map::with_capacity(4);
    settings.insert("yolo".to_owned(), json!(true));
    if let Some(level) = thinking_level {
        settings.insert("thinkingLevel".to_owned(), json!(level));
    }
    settings.insert("notifications".to_owned(), json!(notifications));
    settings.insert("smartEditing".to_owned(), json!(true));
    Value::Object(settings)
}

fn migrated_model_id(metadata: &Map<String, Value>, mode_id: &str) -> Option<String> {
    let current_model_id = non_empty(
        metadata
            .get("currentModelId")
            .and_then(Value::as_str)
            .map(str::to_owned),
    );
    let persisted_mode_id = metadata.get("currentModeId").and_then(Value::as_str);
    let legacy_key = match persisted_mode_id {
        Some(id) if VALID_MODE_IDS.contains(&id) => format!("modeModelId_{id}"),
        _ => format!("modeModelId_{mode_id}"),
    };
    let legacy_model_id = non_empty(
        metadata
            .get(&legacy_key)
            .and_then(Value::as_str)
            .map(str::to_owned),
    );
    let legacy_keys = metadata
        .keys()
        .filter(|key| key.starts_with("modeModelId_"))
        .count();
    let version = metadata
        .get("modelPersistenceVersion")
        .and_then(Value::as_u64);
    let newer_format = version.is_some_and(|value| value > 2);
    let single_model_format = version == Some(2) || newer_format;
    let model_id = if single_model_format {
        current_model_id
    } else {
        legacy_model_id.or(current_model_id)
    };
    if newer_format || (single_model_format && legacy_keys == 0) {
        return model_id;
    }
    if model_id.is_none() && legacy_keys == 0 {
        return None;
    }
    model_id
}

fn storage_failure(error: sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller session state storage failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading controller session state"}),
        headers,
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Method;

    const PIN: &[u8] = include_bytes!("rust-controller-om-overview-glm-original.json");

    fn rows() -> Vec<Value> {
        let pin: Value = serde_json::from_slice(PIN).expect("pin parses");
        pin["requests"].as_array().expect("requests").clone()
    }

    fn registry() -> Registry {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        Registry::new(receiver)
    }

    fn storage() -> ProjectReads {
        ProjectReads {
            pool: sqlx::PgPool::connect_lazy(
                "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
            )
            .expect("lazy pool"),
            split_window: crate::units::SplitWindow::default(),
            integrations: &[],
            session_repository_registered: false,
            version_control_configured: false,
            sessions: std::sync::Arc::new(dev::session_runtime::test_registry()),
            native_features: false,
            mcp_configuration: None,
            absent_integration_status: false,
            cold_session_integrations: None,
            cold_run_queue: false,
            sandbox_env_key: crate::units::SandboxEnvKey::from_config(
                "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            )
            .expect("synthetic key"),
            cold_model_catalog: false,
            catalog_state: crate::catalog_environment::CatalogState::Unavailable,
            provider_check_client: reqwest::Client::new(),
            gitlab: None,
            github_webhook_secret: String::new(),
            github_app: None,
            gitlab_webhook_secret: String::new(),
            local_factory_settings: false,
            integrations_readiness: crate::units::IntegrationReadiness::new(
                sqlx::PgPool::connect_lazy(
                    "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
                )
                .expect("lazy pool"),
                crate::units::SandboxEnvKey::from_config(
                    "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
                )
                .expect("synthetic key"),
            ),
            run_slots: factory_dispatcher::slots::SlotsLedger::new(),
            dispatch_limits: mastra_contracts::factory_dispatch_policy::DispatchLimits::new(
                Some(8.0),
                Some(2.0),
            ),
        }
    }

    async fn replay(
        controller_id: &str,
        session_id: &str,
        query: &str,
        origin: Option<&str>,
    ) -> (u64, Value) {
        let uri = format!(
            "http://localhost/api/agent-controller/{controller_id}/sessions/{session_id}{query}"
        );
        let mut builder = Request::builder().method(Method::GET).uri(&uri);
        if let Some(origin) = origin {
            builder = builder.header("origin", origin);
        }
        let request = builder.body(Body::empty()).expect("request builds");
        let response = handle_overview(
            Original::Disabled,
            &storage(),
            &registry(),
            controller_id,
            session_id,
            request,
        )
        .await;
        let status = u64::from(response.status().as_u16());
        let bytes = to_bytes(response.into_body(), 1_048_576)
            .await
            .expect("body reads");
        let value = serde_json::from_slice(&bytes).expect("json body");
        (status, value)
    }

    async fn assert_case(
        name: &str,
        controller_id: &str,
        session_id: &str,
        query: &str,
        origin: Option<&str>,
    ) {
        let rows = rows();
        let row = rows
            .iter()
            .find(|row| row["name"] == name)
            .expect("pinned case");
        let (status, value) = replay(controller_id, session_id, query, origin).await;
        assert_eq!(status, row["status"].as_u64().expect("status"), "{name}");
        assert_eq!(value, row["body"], "{name}");
    }

    #[ignore]
    #[tokio::test]
    async fn om_overview_db_free_failures_match_the_pin() {
        assert_case("unknown_controller", "unknown", "glm-state-cold", "", None).await;
        assert_case(
            "thread_id_array",
            "code",
            "glm-state-cold",
            "?threadId=a&threadId=b",
            None,
        )
        .await;
        assert_case(
            "session_scope_removed",
            "code",
            "glm-state-cold",
            "?sessionScope=",
            None,
        )
        .await;
        assert_case(
            "session_scope_removed_uc",
            "code",
            "glm-state-cold",
            "?sessionScope",
            None,
        )
        .await;
        assert_case(
            "non_loopback_origin",
            "code",
            "glm-state-cold",
            "",
            Some("http://example.com"),
        )
        .await;
    }

    #[ignore]
    #[tokio::test]
    async fn om_overview_states_match_the_pin() {
        assert_case("missing", "code", "glm-state-missing", "", None).await;
        assert_case("foreign_thread", "code", "glm-state-foreign", "", None).await;
        assert_case(
            "requested_thread_missing",
            "code",
            "glm-state-cold",
            "?threadId=glm-state-absent",
            None,
        )
        .await;
        assert_case(
            "requested_thread_foreign",
            "code",
            "glm-state-cold",
            "?threadId=glm-state-foreign",
            None,
        )
        .await;
        assert_case("cold_nondefault", "code", "glm-state-cold", "", None).await;
        assert_case("cold_thresholds", "code", "glm-state-thresholds", "", None).await;
        assert_case(
            "cold_legacy_model",
            "code",
            "glm-state-legacy-model",
            "",
            None,
        )
        .await;
        assert_case(
            "cold_legacy_only",
            "code",
            "glm-state-legacy-only",
            "",
            None,
        )
        .await;
        assert_case("cold_null_level", "code", "glm-state-null-level", "", None).await;
        assert_case("cold_defaults", "code", "glm-state-defaults", "", None).await;
        assert_case(
            "encoded_controller",
            "c%6Fde",
            "glm-state-defaults",
            "",
            None,
        )
        .await;
        assert_case(
            "encoded_session",
            "c%6Fde",
            "glm-state-default%73",
            "",
            None,
        )
        .await;
        assert_case(
            "unknown_query_parameter",
            "code",
            "glm-state-defaults",
            "?unrecognized=1",
            None,
        )
        .await;
        assert_case("invalid_tasks", "code", "glm-state-invalid-tasks", "", None).await;
        assert_case(
            "requested_thread_same_resource",
            "code",
            "glm-state-cold",
            "?threadId=glm-state-defaults",
            None,
        )
        .await;
        assert_case(
            "requested_thread_empty",
            "code",
            "glm-state-cold",
            "?threadId=",
            None,
        )
        .await;
        assert_case(
            "live_after_model_switch",
            "code",
            "glm-state-live",
            "",
            None,
        )
        .await;
        assert_case("live_after_mode_switch", "code", "glm-state-live", "", None).await;
        assert_case("resumed_exact_thread", "code", "glm-state-cold", "", None).await;
        assert_case("runs_and_messages", "code", "glm-state-runs", "", None).await;
    }
}
