use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::lifecycle::{BindOutcome, CreateError};
use super::{
    ProjectReads, Registry, controller_not_found, json_kind, native_json, session_not_started,
    stream,
};
use crate::units::hono_decode_component;

const OWNED_SOURCE_SQL: &str = r#"SELECT title, "resourceId" FROM mastra_threads WHERE id = $1"#;

const CLONE_THREAD_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
    INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
    SELECT gen_random_uuid()::text, $2, $3,
        jsonb_build_object(
            'ownerId', 'mastra-code'::text,
            'createdBy', 'mastra-code'::text,
            'factorySessionId', $4::text,
            'clone', jsonb_strip_nulls(jsonb_build_object(
                'sourceThreadId', $1::text,
                'clonedAt', to_char(stamp.at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
                'lastMessageId', (SELECT id FROM mastra_messages WHERE thread_id = $1 ORDER BY "createdAt" DESC LIMIT 1)
            ))
        ),
        stamp.at AT TIME ZONE 'UTC', stamp.at, stamp.at AT TIME ZONE 'UTC', stamp.at
    FROM stamp
    RETURNING mastra_threads.id,
        to_char(mastra_threads."createdAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
        (SELECT id FROM mastra_messages WHERE thread_id = $1 ORDER BY "createdAt" DESC LIMIT 1)"#;

const COPY_MESSAGES_SQL: &str = r#"INSERT INTO mastra_messages (id, thread_id, content, "createdAt", "createdAtZ", role, type, "resourceId")
    SELECT gen_random_uuid()::text, $1, content, "createdAt", "createdAtZ", role, type, $2
    FROM mastra_messages WHERE thread_id = $3"#;

#[derive(Default)]
struct CloneBody {
    source_thread_id: Option<String>,
    title: Option<String>,
}

struct Persisted {
    new_id: String,
    created_at: String,
    last_message_id: Option<String>,
}

pub(super) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    raw_body: Option<&[u8]>,
    headers: &HeaderMap,
) -> Response {
    let session = hono_decode_component(session_id);
    match super::thread_rename::guarded_resource(storage, registry, &session).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    }
    let parsed = match parse_clone_body(raw_body, headers) {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let controller = hono_decode_component(controller_id);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let ctx = match registry.resolve_clone(storage, &session).await {
        Ok(Some(ctx)) => ctx,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session),
                headers,
            );
        }
        Err(error) => return clone_operation_error(error, headers),
    };
    let source = parsed
        .source_thread_id
        .clone()
        .or(ctx.bound_thread)
        .unwrap_or_default();
    if source.is_empty() {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"No source thread to clone"}),
            headers,
        );
    }
    let owned = match sqlx::query_as::<_, (String, String)>(OWNED_SOURCE_SQL)
        .bind(&source)
        .fetch_optional(&storage.pool)
        .await
    {
        Ok(Some(row)) if row.1 == ctx.resource => row,
        Ok(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":format!("Thread not found: {source}")}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    };
    let (src_title, _) = owned;
    let computed_title = parsed
        .title
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| {
            if src_title.is_empty() {
                String::new()
            } else {
                format!("Clone of {src_title}")
            }
        });
    let Persisted {
        new_id,
        created_at,
        last_message_id,
    } = match persist_clone(
        &storage.pool,
        &source,
        &ctx.resource,
        &computed_title,
        &session,
    )
    .await
    {
        Ok(persisted) => persisted,
        Err(error) => return failed(error, headers),
    };
    match registry.bind_thread(storage, &session, &new_id).await {
        Ok(BindOutcome::NotStarted) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(&session),
            headers,
        ),
        Ok(BindOutcome::Bound { events, .. }) | Ok(BindOutcome::Switched { events, .. }) => {
            if let Some(events) = events.as_ref() {
                let mut clone_metadata = Map::new();
                clone_metadata.insert("sourceThreadId".to_owned(), json!(source));
                clone_metadata.insert("clonedAt".to_owned(), json!(created_at));
                if let Some(last_message_id) = &last_message_id {
                    clone_metadata.insert("lastMessageId".to_owned(), json!(last_message_id));
                }
                let mut event_metadata = Map::new();
                event_metadata.insert("ownerId".to_owned(), json!("mastra-code"));
                event_metadata.insert("createdBy".to_owned(), json!("mastra-code"));
                event_metadata.insert("clone".to_owned(), Value::Object(clone_metadata));
                stream::publish_model_events(
                    events,
                    [json!({
                        "type": "thread_created",
                        "thread": {
                            "id": new_id,
                            "resourceId": ctx.resource,
                            "title": computed_title,
                            "createdAt": created_at,
                            "updatedAt": created_at,
                            "metadata": Value::Object(event_metadata),
                        }
                    })],
                );
            }
            native_json(
                StatusCode::OK,
                super::thread_create::thread_body_fields(
                    &new_id,
                    &computed_title,
                    &ctx.resource,
                    &created_at,
                ),
                headers,
            )
        }
        Err(error) => clone_operation_error(error, headers),
    }
}

fn clone_operation_error(error: CreateError, headers: &HeaderMap) -> Response {
    match error {
        CreateError::Denied => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            headers,
        ),
        CreateError::Database(db_error) => {
            tracing::error!(%db_error, "controller thread clone failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error cloning controller thread"}),
                headers,
            )
        }
        other => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":other.to_string()}),
            headers,
        ),
    }
}

fn parse_clone_body(raw: Option<&[u8]>, headers: &HeaderMap) -> Result<CloneBody, Response> {
    let Some(body) = super::thread_create::parse_optional_object(raw, headers)? else {
        return Ok(CloneBody::default());
    };
    let mut issues = Vec::new();
    let source_thread_id = match body.get("sourceThreadId") {
        Some(Value::String(value)) => Some(value.clone()),
        Some(other) => {
            issues.push(json!({
                "field": "sourceThreadId",
                "message": format!("Invalid input: expected string, received {}", json_kind(other)),
            }));
            None
        }
        None => None,
    };
    let title = match body.get("title") {
        Some(Value::String(value)) => Some(value.clone()),
        Some(other) => {
            issues.push(json!({
                "field": "title",
                "message": format!("Invalid input: expected string, received {}", json_kind(other)),
            }));
            None
        }
        None => None,
    };
    if !issues.is_empty() {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            headers,
        ));
    }
    Ok(CloneBody {
        source_thread_id,
        title,
    })
}

async fn persist_clone(
    pool: &PgPool,
    source: &str,
    resource: &str,
    title: &str,
    session_id: &str,
) -> Result<Persisted, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let row = sqlx::query_as::<_, (String, String, Option<String>)>(CLONE_THREAD_SQL)
        .bind(source)
        .bind(resource)
        .bind(title)
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((new_id, created_at, last_message_id)) = row else {
        return Err(sqlx::Error::RowNotFound);
    };
    sqlx::query(COPY_MESSAGES_SQL)
        .bind(&new_id)
        .bind(resource)
        .bind(source)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Persisted {
        new_id,
        created_at,
        last_message_id,
    })
}

fn failed(error: sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller thread clone failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error cloning controller thread"}),
        headers,
    )
}
