use axum::{extract::Request, http::StatusCode, response::Response};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{ProjectReads, native_json, plain_loopback_request};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
    hono_query_pairs,
};

const DEFAULT_MODE: &str = "build";
const DEFAULT_MODEL: &str = "openai/gpt-5.6-sol";
const OBSERVATION_THRESHOLD: i64 = 30_000;
const REFLECTION_THRESHOLD: i64 = 40_000;
const THINKING_LEVELS: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];
const NOTIFICATIONS: [&str; 4] = ["off", "bell", "system", "both"];

#[derive(Debug, thiserror::Error)]
pub(in crate::units) enum StateError {
    #[error("No session has been started")]
    NotStarted,
    #[error("thread \"{0}\" not found")]
    UnknownThread(String),
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

pub(in crate::units) struct Binding {
    pub resource: String,
    pub thread: String,
}

#[derive(sqlx::FromRow)]
struct ThreadRow {
    id: String,
    metadata: Option<Value>,
    owned: bool,
}

const THREADS_SQL: &str = r#"
    SELECT id, CASE WHEN "resourceId" = $2 THEN metadata ELSE NULL END AS metadata,
           "resourceId" = $2 AS owned
    FROM mastra_threads WHERE id = ANY($1)
"#;
const TASKS_SQL: &str =
    "SELECT value FROM mastra_thread_state WHERE \"threadId\" = $1 AND type = 'task' LIMIT 1";

async fn load_threads(
    pool: &PgPool,
    resource: &str,
    ids: &[&str],
) -> Result<Vec<ThreadRow>, StateError> {
    Ok(sqlx::query_as::<_, ThreadRow>(THREADS_SQL)
        .bind(ids)
        .bind(resource)
        .fetch_all(pool)
        .await?)
}

async fn stored_tasks(pool: &PgPool, thread: &str) -> Result<Option<Value>, StateError> {
    Ok(sqlx::query_scalar::<_, Value>(TASKS_SQL)
        .bind(thread)
        .fetch_optional(pool)
        .await?)
}

fn owned(rows: &[ThreadRow], id: &str) -> Option<Map<String, Value>> {
    rows.iter()
        .find(|row| row.id == id)
        .filter(|row| row.owned)
        .and_then(|row| row.metadata.clone())
        .map(|value| match value {
            Value::Object(map) => map,
            _ => Map::new(),
        })
}

fn threshold(metadata: &Map<String, Value>, key: &str, fallback: i64) -> i64 {
    metadata
        .get(key)
        .and_then(Value::as_i64)
        .map_or(fallback, |value| value)
}

fn one_of(metadata: &Map<String, Value>, key: &str, allowed: &[&str]) -> Option<String> {
    metadata
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| allowed.contains(value))
        .map(str::to_owned)
}

pub(in crate::units) fn resolved_model(metadata: &Map<String, Value>) -> String {
    let current = metadata
        .get("currentModelId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    let single = metadata
        .get("modelPersistenceVersion")
        .and_then(Value::as_f64)
        .is_some_and(|version| version >= 2.0);
    let legacy_key = format!(
        "modeModelId_{}",
        metadata
            .get("currentModeId")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_MODE)
    );
    match (single, metadata.get(&legacy_key).and_then(Value::as_str)) {
        (false, Some(legacy)) => legacy.to_owned(),
        _ => current.map_or_else(|| DEFAULT_MODEL.to_owned(), str::to_owned),
    }
}

fn resolved_mode(metadata: &Map<String, Value>) -> String {
    metadata
        .get("currentModeId")
        .and_then(Value::as_str)
        .filter(|mode| *mode == DEFAULT_MODE)
        .map_or_else(|| DEFAULT_MODE.to_owned(), str::to_owned)
}

fn settings(metadata: &Map<String, Value>) -> Value {
    let mut settings = Map::new();
    settings.insert("yolo".to_owned(), json!(true));
    if let Some(level) = one_of(metadata, "thinkingLevel", &THINKING_LEVELS) {
        settings.insert("thinkingLevel".to_owned(), json!(level));
    }
    settings.insert(
        "notifications".to_owned(),
        json!(
            one_of(metadata, "notifications", &NOTIFICATIONS).unwrap_or_else(|| "off".to_owned())
        ),
    );
    settings.insert("smartEditing".to_owned(), json!(true));
    Value::Object(settings)
}

fn idle_progress(metadata: &Map<String, Value>) -> Value {
    json!({
        "status":"idle","pendingTokens":0,
        "threshold":threshold(metadata, "observationThreshold", OBSERVATION_THRESHOLD),
        "thresholdPercent":0,"observationTokens":0,
        "reflectionThreshold":threshold(metadata, "reflectionThreshold", REFLECTION_THRESHOLD),
        "reflectionThresholdPercent":0,
        "projectedMessageRemoval":0,"projectedReflectionSavings":0
    })
}

fn tasks(value: Option<Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) if items.iter().all(valid_task) => {
            items.iter().map(ordered_task).collect()
        }
        _ => Vec::new(),
    }
}

fn valid_task(item: &Value) -> bool {
    match item {
        Value::Object(task) => {
            task.get("id").is_some_and(Value::is_string)
                && task.get("content").is_some_and(Value::is_string)
                && task.get("activeForm").is_some_and(Value::is_string)
                && task
                    .get("status")
                    .and_then(Value::as_str)
                    .is_some_and(|status| matches!(status, "pending" | "in_progress" | "completed"))
        }
        _ => false,
    }
}

fn ordered_task(item: &Value) -> Value {
    let Some(task) = item.as_object() else {
        return Value::Null;
    };
    let mut ordered = Map::new();
    for key in ["id", "content", "status", "activeForm"] {
        if let Some(value) = task.get(key) {
            ordered.insert(key.to_owned(), value.clone());
        }
    }
    Value::Object(ordered)
}

fn body(
    controller_id: &str,
    session_id: &str,
    resource: &str,
    metadata: &Map<String, Value>,
    thread: &str,
    tasks: Vec<Value>,
) -> Value {
    json!({
        "controllerId":controller_id,
        "sessionId":session_id,
        "resourceId":resource,
        "threadId":thread,
        "modeId":resolved_mode(metadata),
        "modelId":resolved_model(metadata),
        "running":false,
        "tasks":tasks,
        "omProgress":idle_progress(metadata),
        "tokenUsage":{
            "promptTokens":0,"completionTokens":0,"totalTokens":0,
            "cachedInputTokens":0,"cacheCreationInputTokens":0
        },
        "settings":settings(metadata)
    })
}

pub(in crate::units) async fn project(
    pool: &PgPool,
    controller_id: &str,
    session_id: &str,
    binding: &Binding,
    requested_thread: Option<&str>,
) -> Result<Value, StateError> {
    let reported = requested_thread.unwrap_or(binding.thread.as_str());
    let ids: Vec<&str> = [Some(binding.thread.as_str()), requested_thread]
        .into_iter()
        .flatten()
        .collect();
    let rows = load_threads(pool, &binding.resource, &ids).await?;
    let bound = owned(&rows, &binding.thread).ok_or(StateError::NotStarted)?;
    if let Some(requested) = requested_thread.filter(|thread| !thread.is_empty())
        && owned(&rows, requested).is_none()
    {
        return Err(StateError::UnknownThread(requested.to_owned()));
    }
    let tasks = if reported.is_empty() {
        Vec::new()
    } else {
        tasks(stored_tasks(pool, reported).await?)
    };
    Ok(body(
        controller_id,
        session_id,
        &binding.resource,
        &bound,
        reported,
        tasks,
    ))
}

fn controller_not_found(controller_id: &str) -> Value {
    json!({"error":format!("agent controller \"{controller_id}\" not found")})
}

fn session_not_started(session_id: &str) -> Value {
    json!({"error":format!(
        "No session \"{session_id}\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
    )})
}

fn storage_failure(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading controller session state"}),
        headers,
    )
}

pub(in crate::units) async fn handle(
    storage: &ProjectReads,
    controller_id: &str,
    session_id: &str,
    binding: Option<Binding>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    let mut threads = hono_query_pairs(&request)
        .into_iter()
        .filter(|(key, _)| key == "threadId");
    let requested_thread = match (threads.next(), threads.next()) {
        (Some((_, thread)), None) => Some(thread.to_string()),
        (Some(_), Some(_)) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid query parameters","issues":[{
                    "field":"threadId",
                    "message":"Invalid input: expected string, received array"
                }]}),
                &headers,
            );
        }
        (None, _) => None,
    };
    let controller_id = hono_decode_component(controller_id).into_owned();
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            &headers,
        );
    }
    let session_id = hono_decode_component(session_id).into_owned();
    let live_resource = binding.as_ref().map(|binding| binding.resource.as_str());
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        storage.integrations,
        live_resource,
    )
    .await
    {
        Ok(Some(resource)) => resource,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                &headers,
            );
        }
        Err(error) => {
            tracing::error!(%error, "controller session state guard failed");
            return storage_failure(&headers);
        }
    };
    let binding = binding.unwrap_or_else(|| Binding {
        resource,
        thread: session_id.clone(),
    });
    match project(
        &storage.pool,
        &controller_id,
        &session_id,
        &binding,
        requested_thread.as_deref(),
    )
    .await
    {
        Ok(body) => native_json(StatusCode::OK, body, &headers),
        Err(StateError::NotStarted) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(&session_id),
            &headers,
        ),
        Err(StateError::UnknownThread(thread)) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("thread \"{thread}\" not found")}),
            &headers,
        ),
        Err(StateError::Storage(error)) => {
            tracing::error!(%error, "controller session state storage failed");
            storage_failure(&headers)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn state(metadata: Value) -> Map<String, Value> {
        metadata.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn model_follows_persistence_version_then_legacy_mode_key() {
        assert_eq!(resolved_model(&state(json!({}))), "openai/gpt-5.6-sol");
        assert_eq!(
            resolved_model(&state(
                json!({"currentModelId":"synthetic/cold-model","modelPersistenceVersion":2})
            )),
            "synthetic/cold-model"
        );
        assert_eq!(
            resolved_model(&state(
                json!({"currentModeId":"build","modeModelId_build":"synthetic/legacy-build"})
            )),
            "synthetic/legacy-build"
        );
        assert_eq!(
            resolved_model(&state(
                json!({"currentModeId":"synthetic/single","modeModelId_plan":"synthetic/legacy-plan"})
            )),
            "openai/gpt-5.6-sol"
        );
    }

    #[test]
    fn settings_keep_only_valid_enums_and_omit_an_absent_thinking_level() {
        assert_eq!(
            settings(&state(json!({}))),
            json!({"yolo":true,"notifications":"off","smartEditing":true})
        );
        assert_eq!(
            settings(&state(
                json!({"thinkingLevel":"high","notifications":"bell"})
            )),
            json!({"yolo":true,"notifications":"bell","thinkingLevel":"high","smartEditing":true})
        );
        assert_eq!(
            settings(&state(
                json!({"thinkingLevel":"loud","notifications":"megaphone"})
            )),
            json!({"yolo":true,"notifications":"off","smartEditing":true})
        );
    }

    #[test]
    fn progress_hydrates_numeric_thresholds_or_defaults() {
        assert_eq!(
            idle_progress(&state(
                json!({"observationThreshold":12345,"reflectionThreshold":23456})
            )),
            json!({
                "status":"idle","pendingTokens":0,"threshold":12345,"thresholdPercent":0,
                "observationTokens":0,"reflectionThreshold":23456,"reflectionThresholdPercent":0,
                "projectedMessageRemoval":0,"projectedReflectionSavings":0
            })
        );
        assert_eq!(
            idle_progress(&state(json!({})))["reflectionThreshold"],
            40_000
        );
    }

    #[test]
    fn tasks_require_well_formed_items_or_project_to_none() {
        let valid = json!([
            {"id":"t1","content":"Read the spec","status":"completed","activeForm":"Reading the spec"},
            {"id":"t2","content":"Port the route","status":"in_progress","activeForm":"Porting the route"}
        ]);
        assert_eq!(json!(tasks(Some(valid.clone()))), valid);
        assert!(
            tasks(Some(json!([
                {"id":"t1","content":"Missing activeForm","status":"pending"},
                {"content":"Missing id","status":"pending","activeForm":"Working"}
            ])))
            .is_empty()
        );
        assert!(tasks(None).is_empty());
        assert!(tasks(Some(json!("not a list"))).is_empty());
    }

    #[test]
    fn unknown_mode_reports_build() {
        assert_eq!(
            resolved_mode(&state(json!({"currentModeId":"nonexistent-mode"}))),
            "build"
        );
    }
}
