use std::collections::HashMap;

use axum::{
    http::{HeaderMap, StatusCode, header::CONTENT_TYPE},
    response::Response,
};
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::super::hono_decode_component;
use super::lifecycle::{CreateError, Session, resume_session};
use super::stream::{Snapshot, rebind};
use super::{
    ProjectReads, Registry, controller_not_found, json_kind, native_json, session_not_started,
};
use crate::units::factory_session_reads::guarded_session_resource_with_live;

pub(in crate::units) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    raw_body: Option<&[u8]>,
    headers: &HeaderMap,
) -> Response {
    let session_id = hono_decode_component(session_id);
    let live_resource = registry.resource_for(&session_id).await;
    let guarded = guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        storage.integrations,
        live_resource.as_deref(),
    )
    .await;
    let reachable = match guarded {
        Ok(reachable) => reachable.is_some_and(|resource| !resource.is_empty()),
        Err(error) => return failed(CreateError::Database(error), headers),
    };
    if !reachable {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            headers,
        );
    }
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
    match create(registry, storage, &mut sessions, &session_id, &title).await {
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
    title: &str,
) -> Result<Value, CreateError> {
    let pool = &storage.pool;
    let (resource, tags, had_stream) = match resume_session(sessions, storage, session_id).await? {
        Some(session) => (
            session.resource.clone(),
            session.tags.clone(),
            session.stream.is_some(),
        ),
        None if session_id == "local" => (session_id.to_owned(), Map::new(), false),
        None => return Err(CreateError::Denied),
    };
    let created = insert(
        pool,
        &resource,
        title,
        &metadata(registry, &tags),
        session_id,
    )
    .await?;
    if let Some(session) = sessions.get_mut(session_id) {
        session.thread = created.id.clone();
        if had_stream && let Some(events) = &session.stream {
            match Snapshot::load(pool, &resource, &created.id).await {
                Ok(Some(snapshot)) => rebind(events, snapshot),
                Ok(None) => {}
                Err(error) => tracing::error!(%error, "controller stream thread rebind failed"),
            }
        }
    }
    Ok(thread_body_fields(
        &created.id,
        title,
        &resource,
        &created.created_at,
    ))
}

struct Created {
    id: String,
    created_at: String,
}

fn metadata(registry: &Registry, tags: &Map<String, Value>) -> Map<String, Value> {
    let mut metadata = tags.clone();
    metadata.insert("ownerId".to_owned(), json!("mastra-code"));
    metadata.insert("createdBy".to_owned(), json!("mastra-code"));
    metadata.insert("currentModeId".to_owned(), json!("build"));
    metadata.insert("currentModelId".to_owned(), json!(registry.build_model));
    metadata.insert("modelPersistenceVersion".to_owned(), json!(2));
    metadata
}

async fn insert(
    pool: &PgPool,
    resource: &str,
    title: &str,
    metadata: &Map<String, Value>,
    session_id: &str,
) -> Result<Created, CreateError> {
    let mut tx = pool.begin().await?;
    let row: Option<(String, String)> = sqlx::query_as(
        r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
        INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
        SELECT gen_random_uuid()::text, $1, $2, $3, at AT TIME ZONE 'UTC', at AT TIME ZONE 'UTC', at, at
        FROM stamp
        RETURNING id, to_char("createdAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')"#,
    )
    .bind(resource)
    .bind(title)
    .bind(Value::Object(metadata.clone()))
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, created_at)) = row else {
        return Err(CreateError::Database(sqlx::Error::RowNotFound));
    };
    tx.commit().await?;
    let stamped = sqlx::query(
        r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
        UPDATE mastra_threads SET metadata = metadata || jsonb_build_object('factorySessionId', $2::text),
            "updatedAt" = stamp.at AT TIME ZONE 'UTC', "updatedAtZ" = stamp.at
        FROM stamp WHERE mastra_threads.id = $1 AND mastra_threads."resourceId" = $3"#,
    )
    .bind(&id)
    .bind(session_id)
    .bind(resource)
    .execute(pool)
    .await?
    .rows_affected();
    if stamped != 1 {
        return Err(CreateError::Database(sqlx::Error::RowNotFound));
    }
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
