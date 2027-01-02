use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{
    ProjectReads, Registry, controller_not_found, native_json, session_not_started, stream,
};
use crate::units::{
    factory_session_model_policy as model_context,
    factory_session_reads::{
        ProjectScope, guarded_session_resource_for_request, own_thread_for_request,
        thread_row_for_request,
    },
    hono_decode_component,
};

const LOCAL: &str = "local";
const SUPPORTED_STATE_KEYS: &[&str] = &[
    "thinkingLevel",
    "notifications",
    "permissionRules",
    "observerModelId",
    "reflectorModelId",
    "observerModelSelection",
    "reflectorModelSelection",
    "observationThreshold",
    "reflectionThreshold",
    "cavemanObservations",
    "observeAttachments",
];
const WRITE_STATE_SCOPED_SQL: &str = r#"WITH stored AS MATERIALIZED (
    SELECT CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END AS previous
    FROM scarlett_threads
    WHERE id = $1 AND "resourceId" = $2
      AND ($4::text IS NULL OR (org_id = $4 AND project_id = $5) OR (org_id IS NULL AND EXISTS (
        SELECT 1 FROM source_control_sessions s
        LEFT JOIN factory_project_repositories pr ON pr.id = s.project_repository_id::uuid
        LEFT JOIN factory_project_source_control_connections c
            ON c.id = pr.connection_id::uuid
        WHERE s.session_id = scarlett_threads.id AND s.org_id = $4
            AND COALESCE(s.factory_project_id, c.factory_project_id)::uuid = $5)))
    FOR UPDATE
), stamp AS (
    SELECT date_trunc('milliseconds', clock_timestamp()) AS at
), updated AS (
    UPDATE scarlett_threads
    SET metadata = stored.previous || $3::jsonb,
        "updatedAt" = stamp.at AT TIME ZONE 'UTC',
        "updatedAtZ" = stamp.at
    FROM stored, stamp
    WHERE id = $1 AND "resourceId" = $2
      AND (stored.previous || $3::jsonb) IS DISTINCT FROM stored.previous
    RETURNING stored.previous
)
SELECT stored.previous FROM stored LEFT JOIN updated ON TRUE"#;

pub(super) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
    scope: Option<&ProjectScope>,
) -> Response {
    let integrations = storage.integrations;
    let controller = hono_decode_component(controller_id);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let Some(Value::Object(request)) = body else {
        return invalid_body("root", "object", "undefined", headers);
    };
    let Some(Value::Object(updates)) = request.get("state") else {
        let received = request.get("state").map_or("undefined", json_kind);
        return invalid_body("state", "record", received, headers);
    };
    if let Some(key) = updates.keys().find(|key| !persisted_key(key)) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Unsupported controller state key","key":key}),
            headers,
        );
    }
    if let Some(rules) = updates.get("permissionRules")
        && !super::turn::valid_permission_rules(rules)
    {
        return invalid_body(
            "state.permissionRules",
            "valid permissionRules",
            json_kind(rules),
            headers,
        );
    }
    let session = hono_decode_component(session_id);
    let _transition = registry.transition_guard(&session).await;
    let live_resource = match registry.resource_for(&session).await {
        Some(resource) => resource,
        None => {
            return match thread_row_for_request(&storage.pool, &session, scope).await {
                Ok(Some(_)) => native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"Session not found"}),
                    headers,
                ),
                Ok(None) => native_json(
                    StatusCode::NOT_FOUND,
                    session_not_started(&session),
                    headers,
                ),
                Err(error) => failed(error, headers),
            };
        }
    };
    let live_thread = registry.thread_for(&session).await;
    let resource = match guarded_session_resource_for_request(
        &storage.pool,
        &session,
        integrations,
        Some(&live_resource),
        scope,
    )
    .await
    {
        Ok(Some(resource)) => resource,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    };
    let bound = live_thread.as_deref().unwrap_or(&session);
    let thread = match own_thread_for_request(&storage.pool, bound, &resource, scope).await {
        Ok(Some(thread)) => thread,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    };
    match model_context::check_authority(
        &storage.pool,
        LOCAL,
        model_context::Address {
            session: &session,
            resource: &resource,
            thread: &thread,
        },
        integrations,
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(denial)) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":denial.to_string()}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    }
    let persisted = persisted_state(updates);
    match persist_state(&storage.pool, &thread, &resource, &persisted, scope).await {
        Ok(Some(previous)) => {
            publish_state(registry, storage, &session, &previous, &persisted, scope).await;
            native_json(StatusCode::OK, json!({"ok":true}), headers)
        }
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(&session),
            headers,
        ),
        Err(error) => failed(error, headers),
    }
}

fn persisted_state(updates: &Map<String, Value>) -> Map<String, Value> {
    updates
        .iter()
        .filter(|(key, _)| persisted_key(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

fn persisted_key(key: &str) -> bool {
    SUPPORTED_STATE_KEYS.contains(&key)
        || key == "subagentModelId"
        || key.strip_prefix("subagentModelId_").is_some_and(|name| {
            !name.is_empty() && !name.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        })
}

async fn persist_state(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    updates: &Map<String, Value>,
    scope: Option<&ProjectScope>,
) -> Result<Option<Value>, sqlx::Error> {
    let previous = sqlx::query_scalar::<_, Value>(WRITE_STATE_SCOPED_SQL)
        .bind(thread)
        .bind(resource)
        .bind(Value::Object(updates.clone()))
        .bind(scope.map(ProjectScope::org_id))
        .bind(scope.map(ProjectScope::project_id))
        .fetch_optional(pool)
        .await?;
    Ok(previous)
}

async fn publish_state(
    registry: &Registry,
    storage: &ProjectReads,
    session: &str,
    previous: &Value,
    updates: &Map<String, Value>,
    scope: Option<&ProjectScope>,
) {
    let changed = updates
        .iter()
        .filter(|(key, value)| previous.get(key.as_str()) != Some(*value))
        .map(|(key, _)| key.clone())
        .collect::<Vec<_>>();
    if changed.is_empty() {
        return;
    }
    let state = match previous.as_object() {
        Some(metadata) => {
            let mut state = persisted_state(metadata);
            state.extend(updates.clone());
            Value::Object(state)
        }
        None => Value::Object(updates.clone()),
    };
    match registry.open_stream_in(storage, session, scope).await {
        Ok(Some(events)) => stream::publish_model_events(
            &events,
            [json!({"type":"state_changed","state":state,"changedKeys":changed})],
        ),
        Ok(None) => {}
        Err(error) => tracing::debug!(%error, "controller state stream event not delivered"),
    }
}

fn invalid_body(field: &str, expected: &str, received: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":format!("Invalid input: expected {expected}, received {received}")}]}),
        headers,
    )
}

use scarlett_core::domain::js_text::json_type_name as json_kind;

fn failed(error: sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller state write failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error setting controller session state"}),
        headers,
    )
}
