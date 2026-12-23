use std::sync::Arc;

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgConnection;
#[cfg(test)]
use sqlx::PgPool;

use super::lifecycle::{BindOutcome, CreateError};
use super::stream::Events;
use super::{
    ProjectReads, Registry, controller_not_found, json_kind, native_json, session_not_started,
    stream,
};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
};

const RENAME_THREAD_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
    UPDATE scarlett_threads SET title = $3,
        metadata = (CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END) || '{"titlePinned":true}'::jsonb,
        "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at FROM stamp WHERE id = $1 AND "resourceId" = $2
    RETURNING id"#;

pub(super) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    thread_id: &str,
    raw_body: Option<&[u8]>,
    headers: &HeaderMap,
) -> Response {
    let session = hono_decode_component(session_id);
    let thread = hono_decode_component(thread_id);
    let resource = match guarded_resource(storage, registry, &session).await {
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
    let title = match body_title(raw_body, headers) {
        Ok(title) => title,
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
    rename_and_publish(
        storage, registry, &session, &thread, &resource, &title, headers,
    )
    .await
}

pub(super) async fn guarded_resource(
    storage: &ProjectReads,
    registry: &Registry,
    session: &str,
) -> Result<Option<String>, sqlx::Error> {
    let live_resource = registry.resource_for(session).await;
    guarded_session_resource_with_live(
        &storage.pool,
        session,
        storage.integrations,
        live_resource.as_deref(),
    )
    .await
}

async fn rename_and_publish(
    storage: &ProjectReads,
    registry: &Registry,
    session: &str,
    thread: &str,
    resource: &str,
    title: &str,
    headers: &HeaderMap,
) -> Response {
    let _transition = registry.transition_guard(session).await;
    match guarded_resource(storage, registry, session).await {
        Ok(Some(current_resource)) if current_resource == resource => {}
        Ok(Some(_)) | Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    }
    let mut tx = match storage.pool.begin().await {
        Ok(tx) => tx,
        Err(error) => return failed(error, headers),
    };
    match rename_session_started(registry, &mut tx, session, resource).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(StatusCode::NOT_FOUND, session_not_started(session), headers);
        }
        Err(error) => return failed(error, headers),
    }
    match rename_thread(&mut tx, thread, resource, title).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Thread not found"}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    }
    let prepared = match registry
        .prepare_thread_binding(storage, session, resource, thread, &mut tx)
        .await
    {
        Ok(prepared) => prepared,
        Err(CreateError::Denied) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(CreateError::Database(error)) => return failed(error, headers),
        Err(error) => {
            tracing::error!(%error, "controller thread rename preflight failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error renaming controller thread"}),
                headers,
            );
        }
    };
    let thread = thread.to_owned();
    let title = title.to_owned();
    match prepared
        .commit_with(tx, move |outcome| {
            publish_rename_outcome(outcome, &thread, &title)
        })
        .await
    {
        Ok(()) => native_json(StatusCode::OK, json!({"ok":true}), headers),
        Err(error) => failed(error, headers),
    }
}

fn publish_rename_outcome(outcome: BindOutcome, thread: &str, title: &str) {
    match outcome {
        BindOutcome::Bound { events, .. } => {
            publish_title_updated(events.as_ref(), thread, title);
        }
        BindOutcome::Switched {
            previous, events, ..
        } => {
            if let Some(events) = &events {
                stream::publish_model_events(
                    events,
                    [json!({
                        "type":"thread_changed",
                        "threadId":thread,
                        "previousThreadId":previous
                    })],
                );
            }
            publish_title_updated(events.as_ref(), thread, title);
        }
    }
}

fn publish_title_updated(events: Option<&Arc<Events>>, thread: &str, title: &str) {
    if let Some(events) = events {
        stream::publish_model_events(
            events,
            [json!({"type":"thread_title_updated","threadId":thread,"title":title})],
        );
    }
}

async fn rename_session_started(
    registry: &Registry,
    connection: &mut PgConnection,
    session: &str,
    resource: &str,
) -> Result<bool, sqlx::Error> {
    if registry.resource_for(session).await.is_some() {
        return Ok(true);
    }
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM scarlett_threads WHERE "resourceId" = $2
            AND (id = $1 OR (metadata @> jsonb_build_object('factorySessionId', $1::text)
                AND NOT metadata @> '{"forkedSubagent":true}'::jsonb)))"#,
    )
    .bind(session)
    .bind(resource)
    .fetch_one(connection)
    .await
}

async fn rename_thread(
    connection: &mut PgConnection,
    thread: &str,
    resource: &str,
    title: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query_scalar::<_, String>(RENAME_THREAD_SQL)
        .bind(thread)
        .bind(resource)
        .bind(title)
        .fetch_optional(connection)
        .await?;
    Ok(row.is_some())
}

fn body_title(raw_body: Option<&[u8]>, headers: &HeaderMap) -> Result<String, Response> {
    let Some(request) = super::thread_create::parse_optional_object(raw_body, headers)? else {
        return Err(invalid_body("root", "object", "undefined", headers));
    };
    match request.get("title") {
        Some(Value::String(title)) => Ok(title.clone()),
        Some(other) => Err(invalid_body("title", "string", json_kind(other), headers)),
        None => Err(invalid_body("title", "string", "undefined", headers)),
    }
}

fn invalid_body(field: &str, expected: &str, received: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":format!("Invalid input: expected {expected}, received {received}")}]}),
        headers,
    )
}

fn failed(error: sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller thread rename failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error renaming controller thread"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use super::super::BODY_LIMIT;
    use super::super::test_support::{assert_disposable_database_url, ensure_schema, storage_at};
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        extract::State,
        http::{Method, Request, header},
        response::Response,
    };
    use futures_util::StreamExt;
    use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
    use serde_json::json;
    use tokio::time::timeout;

    async fn seed(pool: &PgPool) {
        sqlx::query(
            "ALTER TABLE scarlett_threads DROP CONSTRAINT IF EXISTS thread_rename_retry_guard",
        )
        .execute(pool)
        .await
        .expect("clear retry guard from previous replay");
        sqlx::query("DELETE FROM scarlett_threads WHERE id = 'thread-rename-live'")
            .execute(pool)
            .await
            .expect("reset live session fixture");
        for (id, resource, title) in [
            ("thread-rename-foreign", "local", "Foreign synthetic"),
            ("thread-rename-retry", "local", "Retry original"),
            (
                "thread-rename-concurrent-a",
                "local",
                "Concurrent A original",
            ),
            (
                "thread-rename-concurrent-b",
                "local",
                "Concurrent B original",
            ),
            (
                "thread-rename-unowned",
                "other-resource",
                "Unowned synthetic",
            ),
            (
                "thread-rename-unreachable",
                "unreachable-synthetic",
                "Unreachable synthetic",
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
                   VALUES ($1,$2,$3,'{}'::jsonb,now(),now())
                   ON CONFLICT (id) DO UPDATE SET "resourceId" = EXCLUDED."resourceId",
                       title = EXCLUDED.title, metadata = EXCLUDED.metadata"#,
            )
            .bind(id)
            .bind(resource)
            .bind(title)
            .execute(pool)
            .await
            .expect("seed thread");
        }
    }

    async fn route_response(
        registry: &Arc<Registry>,
        live_runs: &Arc<LiveRunRegistry>,
        database_url: &str,
        method: Method,
        path: &str,
        body: Option<&str>,
        content_type: Option<&str>,
        origin: &str,
    ) -> Response {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "127.0.0.1:4127")
            .header(header::ORIGIN, origin);
        if let Some(content_type) = content_type {
            builder = builder.header(header::CONTENT_TYPE, content_type);
        }
        let request = builder
            .body(Body::from(body.map_or_else(String::new, str::to_owned)))
            .expect("request builds");
        super::super::handle(
            State(crate::units::original::Original::Disabled),
            axum::Extension(storage_at(database_url)),
            axum::Extension(Arc::clone(registry)),
            axum::Extension(Arc::clone(live_runs)),
            request,
        )
        .await
    }

    struct ReplayContext<'a> {
        registry: &'a Arc<Registry>,
        live_runs: &'a Arc<LiveRunRegistry>,
        database_url: &'a str,
    }

    async fn row_snapshot(pool: &PgPool, thread_id: &str) -> Value {
        sqlx::query_scalar::<_, Value>(
            r#"SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata) ORDER BY id),'[]'::json) FROM scarlett_threads WHERE id=$1"#,
        )
        .bind(thread_id)
        .fetch_one(pool)
        .await
        .expect("thread snapshot reads")
    }

    async fn captured_events(body: Body, count: usize) -> Vec<Value> {
        let mut stream = Box::pin(body.into_data_stream());
        let mut pending = String::new();
        let mut events = Vec::new();
        while events.len() < count {
            let chunk = timeout(Duration::from_secs(10), stream.next())
                .await
                .expect("stream event arrives before deadline")
                .expect("stream remains open")
                .expect("stream chunk reads");
            pending.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(boundary) = pending.find("\n\n") {
                let frame = pending[..boundary].to_owned();
                pending.drain(..boundary + 2);
                for line in frame.lines().filter_map(|line| line.strip_prefix("data:")) {
                    if let Ok(event) = serde_json::from_str::<Value>(line.trim())
                        && matches!(
                            event["type"].as_str(),
                            Some("thread_title_updated" | "thread_changed")
                        )
                    {
                        events.push(event);
                        if events.len() == count {
                            break;
                        }
                    }
                }
            }
        }
        events
    }
}
