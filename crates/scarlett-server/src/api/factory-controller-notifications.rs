use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::{SecondsFormat, Utc};
use scarlett_runtime::pg::notifications;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{ProjectReads, Registry, controller_not_found, native_json, session_not_started};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
};

const PRIORITIES: &[&str] = &["low", "medium", "high", "urgent"];
const FIELDS: &[&str] = &[
    "source",
    "kind",
    "summary",
    "priority",
    "payload",
    "sourceId",
    "dedupeKey",
    "coalesceKey",
    "attributes",
    "metadata",
];
const SESSION_THREAD_SQL: &str = r#"
    SELECT id FROM mastra_threads
    WHERE "resourceId" = $2
      AND (id = $1 OR metadata->>'factorySessionId' = $1)
      AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
    ORDER BY CASE WHEN id = $1 THEN 0 ELSE 1 END,
             COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC') DESC,
             id DESC
    LIMIT 1
"#;
const OWNED_THREAD_SQL: &str =
    r#"SELECT EXISTS (SELECT 1 FROM mastra_threads WHERE id = $1 AND "resourceId" = $2)"#;

pub(super) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let controller_id = hono_decode_component(controller_id);
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let Some(body) = body.and_then(Value::as_object) else {
        let received = body.map_or("undefined", json_kind);
        return invalid_body(
            "root",
            &format!("Invalid input: expected object, received {received}"),
            headers,
        );
    };
    let signal = FIELDS
        .iter()
        .filter_map(|field| {
            body.get(*field)
                .map(|value| ((*field).to_owned(), value.clone()))
        })
        .collect::<Map<_, _>>();
    if let Some(error) = validate_signal(&signal) {
        return native_json(StatusCode::BAD_REQUEST, error, headers);
    }

    let session_id = hono_decode_component(session_id);
    let live_resource = registry.resource_for(&session_id).await;
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        storage.integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) if !resource.is_empty() => resource,
        Ok(_) => return not_started(&session_id, headers),
        Err(error) => return storage_error(error, headers),
    };
    let live_thread = registry.thread_for(&session_id).await;
    let thread = match resolve_thread(
        &storage.pool,
        &session_id,
        &resource,
        live_thread.as_deref(),
    )
    .await
    {
        Ok(Some(thread)) => thread,
        Ok(None) => return not_started(&session_id, headers),
        Err(error) => return storage_error(error, headers),
    };

    let mut signal = Value::Object(signal);
    signal["summaryAt"] = json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true));
    signal["deliveryReason"] = json!("controller-notification-summary");
    let receipt = match persist(&storage.pool, &thread, &resource, &signal).await {
        Ok(receipt) => receipt,
        Err(error) => return storage_error(error, headers),
    };
    native_json(
        StatusCode::OK,
        json!({
            "accepted": true,
            "notificationId": receipt.id,
            "decision": "summarize"
        }),
        headers,
    )
}

async fn persist(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    signal: &Value,
) -> sqlx::Result<notifications::Receipt> {
    let mut transaction = pool.begin().await?;
    let receipt =
        notifications::receive(&mut transaction, thread, resource, "code-agent", signal).await?;
    transaction.commit().await?;
    Ok(receipt)
}

fn validate_signal(signal: &Map<String, Value>) -> Option<Value> {
    for field in ["source", "kind", "summary"] {
        if !signal.get(field).is_some_and(Value::is_string) {
            let received = signal.get(field).map_or("undefined", json_kind);
            return Some(invalid_field(
                field,
                format!("Invalid input: expected string, received {received}"),
            ));
        }
    }
    for field in ["sourceId", "dedupeKey", "coalesceKey"] {
        if signal.get(field).is_some_and(|value| !value.is_string()) {
            let received = signal.get(field).map_or("undefined", json_kind);
            return Some(invalid_field(
                field,
                format!("Invalid input: expected string, received {received}"),
            ));
        }
    }
    if signal.get("priority").is_some_and(|value| {
        !value
            .as_str()
            .is_some_and(|priority| PRIORITIES.contains(&priority))
    }) {
        return Some(invalid_field(
            "priority",
            format!(
                "Invalid option: expected one of {}",
                PRIORITIES
                    .iter()
                    .map(|priority| format!("\"{priority}\""))
                    .collect::<Vec<_>>()
                    .join("|")
            ),
        ));
    }
    for field in ["attributes", "metadata"] {
        if signal.get(field).is_some_and(|value| !value.is_object()) {
            let received = signal.get(field).map_or("undefined", json_kind);
            return Some(invalid_field(
                field,
                format!("Invalid input: expected record, received {received}"),
            ));
        }
    }
    None
}

async fn resolve_thread(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    live_thread: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    if let Some(thread) = live_thread {
        let owned = sqlx::query_scalar::<_, bool>(OWNED_THREAD_SQL)
            .bind(thread)
            .bind(resource)
            .fetch_one(pool)
            .await?;
        return Ok(owned.then(|| thread.to_owned()));
    }
    sqlx::query_scalar::<_, String>(SESSION_THREAD_SQL)
        .bind(session_id)
        .bind(resource)
        .fetch_optional(pool)
        .await
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn invalid_field(field: &str, message: String) -> Value {
    json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]})
}

fn invalid_body(field: &str, message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        invalid_field(field, message.to_owned()),
        headers,
    )
}

fn not_started(session_id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        session_not_started(session_id),
        headers,
    )
}

fn storage_error(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller notification submission failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}
