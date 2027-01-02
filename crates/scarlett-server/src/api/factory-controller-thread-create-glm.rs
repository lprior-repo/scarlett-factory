use std::collections::HashMap;

use axum::{
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::Response,
};
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::super::hono_decode_component;
use super::lifecycle::{CreateError, Session, resume_session_in};
use super::stream::{Snapshot, rebind};
use super::{
    ProjectReads, Registry, controller_not_found, json_kind, native_json, session_not_started,
};
use crate::units::factory_session_reads::{ProjectScope, guarded_session_resource_for_request};

pub(in crate::units) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    raw_body: Option<&[u8]>,
    headers: &HeaderMap,
    scope: Option<&ProjectScope>,
) -> Response {
    let session_id = hono_decode_component(session_id);
    let _transition = registry.transition_guard(&session_id).await;
    let live_resource = registry.resource_for(&session_id).await;
    let guarded = guarded_session_resource_for_request(
        &storage.pool,
        &session_id,
        storage.integrations,
        live_resource.as_deref(),
        scope,
    )
    .await;
    let resource = match guarded {
        Ok(Some(resource)) if !resource.is_empty() => resource,
        Ok(_) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(error) => return failed(CreateError::Database(error), headers),
    };
    let title = match parse(raw_body, headers) {
        Ok(title) => title,
        Err(response) => return response,
    };
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let mut sessions = registry.shard(&session_id).lock().await;
    if headers.contains_key(super::THREAD_HEADER) {
        if !sessions.contains_key(&*session_id) {
            match resume_session_in(&mut sessions, storage, &session_id, scope).await {
                Ok(Some(_)) => {}
                Ok(None) | Err(CreateError::Denied) => return not_started(&session_id, headers),
                Err(error) => return failed(error, headers),
            }
        }
        if super::thread_header_mismatch(
            headers,
            sessions.get(&*session_id).map(|s| s.thread.as_str()),
        ) {
            return super::thread_conflict(headers);
        }
    }
    match create(
        registry,
        storage,
        &mut sessions,
        &session_id,
        &resource,
        &title,
        scope,
    )
    .await
    {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(CreateError::Denied) => not_started(&session_id, headers),
        Err(error) => failed(error, headers),
    }
}

fn not_started(session_id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        session_not_started(session_id),
        headers,
    )
}

fn parse(raw: Option<&[u8]>, headers: &HeaderMap) -> Result<String, Response> {
    let Some(body) = parse_optional_object(raw, headers)? else {
        return Ok(String::new());
    };
    match body.get("title") {
        None => Ok(String::new()),
        Some(Value::String(title)) => Ok(title.clone()),
        Some(other) => Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"title","message":format!("Invalid input: expected string, received {}", json_kind(other))}]}),
            headers,
        )),
    }
}

pub(super) fn parse_optional_object(
    raw: Option<&[u8]>,
    headers: &HeaderMap,
) -> Result<Option<Map<String, Value>>, Response> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let Some(content_type) = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(None);
    };
    if !content_type.contains("application/json") {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(raw);
    if text.trim().is_empty() {
        return Ok(None);
    }
    let invalid = |field: &str, message: String| {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
            headers,
        )
    };
    match serde_json::from_slice::<Value>(raw) {
        Ok(Value::Object(body)) => Ok(Some(body)),
        Ok(other) => Err(invalid(
            "root",
            format!(
                "Invalid input: expected object, received {}",
                json_kind(&other)
            ),
        )),
        Err(error) => Err(invalid(
            "body",
            json_parse_error(&text).unwrap_or_else(|| error.to_string()),
        )),
    }
}

async fn create(
    registry: &Registry,
    storage: &ProjectReads,
    sessions: &mut HashMap<String, Session>,
    session_id: &str,
    resource: &str,
    title: &str,
    scope: Option<&ProjectScope>,
) -> Result<Value, CreateError> {
    let pool = &storage.pool;
    let (tags, had_stream) = match resume_session_in(sessions, storage, session_id, scope).await? {
        Some(session) => (session.tags.clone(), session.stream.is_some()),
        None if session_id == "local" => (Map::new(), false),
        None => return Err(CreateError::Denied),
    };
    let created = insert(
        pool,
        storage.integrations,
        resource,
        title,
        &metadata(registry, &tags, session_id),
        scope,
    )
    .await?;
    if let Some(session) = sessions.get_mut(session_id) {
        session.thread = created.id.clone();
        if had_stream && let Some(events) = &session.stream {
            match Snapshot::load(pool, resource, &created.id).await {
                Ok(Some(snapshot)) => rebind(events, snapshot),
                Ok(None) => {}
                Err(error) => tracing::error!(%error, "controller stream thread rebind failed"),
            }
        }
    }
    Ok(thread_body_fields(
        &created.id,
        title,
        resource,
        &created.created_at,
    ))
}

struct Created {
    id: String,
    created_at: String,
}

fn metadata(
    registry: &Registry,
    tags: &Map<String, Value>,
    session_id: &str,
) -> Map<String, Value> {
    let mut metadata = tags.clone();
    metadata.insert("factorySessionId".to_owned(), json!(session_id));
    metadata.insert("ownerId".to_owned(), json!("scarlett-code"));
    metadata.insert("createdBy".to_owned(), json!("scarlett-code"));
    metadata.insert("currentModeId".to_owned(), json!("build"));
    metadata.insert("currentModelId".to_owned(), json!(registry.build_model));
    metadata.insert("modelPersistenceVersion".to_owned(), json!(2));
    metadata
}

async fn insert(
    pool: &PgPool,
    integrations: &[&str],
    resource: &str,
    title: &str,
    metadata: &Map<String, Value>,
    scope: Option<&ProjectScope>,
) -> Result<Created, CreateError> {
    let mut tx = pool.begin().await?;
    if crate::units::factory_projects::is_uuid(resource)
        && !crate::units::factory_session_reads::reaches_resource_for_create_for_request(
            &mut tx,
            resource,
            integrations,
            scope,
        )
        .await?
    {
        return Err(CreateError::Denied);
    }
    let org_id = scope.map(|scope| scope.org_id().to_owned());
    let project_id = scope.map(|scope| scope.project_id());
    let row: Option<(String, String)> = sqlx::query_as(
        r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
        INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ", org_id, project_id)
        SELECT gen_random_uuid()::text, $1, $2, $3, at AT TIME ZONE 'UTC', at AT TIME ZONE 'UTC', at, at, $4, $5
        FROM stamp
        RETURNING id, to_char("createdAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')"#,
    )
    .bind(resource)
    .bind(title)
    .bind(Value::Object(metadata.clone()))
    .bind(org_id)
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, created_at)) = row else {
        return Err(CreateError::Database(sqlx::Error::RowNotFound));
    };
    tx.commit().await?;
    Ok(Created { id, created_at })
}

pub(super) fn thread_body_fields(id: &str, title: &str, resource: &str, created_at: &str) -> Value {
    Map::from_iter([
        ("id".to_owned(), Value::String(id.to_owned())),
        ("title".to_owned(), Value::String(title.to_owned())),
        ("resourceId".to_owned(), Value::String(resource.to_owned())),
        ("createdAt".to_owned(), Value::String(created_at.to_owned())),
        ("updatedAt".to_owned(), Value::String(created_at.to_owned())),
    ])
    .into()
}

fn failed(error: CreateError, headers: &HeaderMap) -> Response {
    let status = match &error {
        CreateError::Denied => StatusCode::NOT_FOUND,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let message = match error {
        CreateError::Database(_) => {
            tracing::error!(%error, "controller thread create storage failed");
            "error creating controller thread".to_owned()
        }
        _ => error.to_string(),
    };
    native_json(status, json!({"error":message}), headers)
}

#[cfg(test)]
#[path = "factory-controller-thread-create-glm-tests.rs"]
mod tests;
