use std::sync::Arc;

use axum::{
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};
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
use mastra_contracts::v8_json_diagnostic::json_parse_error;

const RENAME_THREAD_SQL: &str = r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
    UPDATE mastra_threads SET title = $3,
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
    let live_resource = registry.resource_for(&session).await;
    match guarded_session_resource_with_live(
        &storage.pool,
        &session,
        storage.integrations,
        live_resource.as_deref(),
    )
    .await
    {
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
    match registry.bind_thread(storage, &session, &thread).await {
        Ok(BindOutcome::NotStarted) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(&session),
            headers,
        ),
        Ok(BindOutcome::Bound { resource, events }) => {
            rename_and_publish(storage, &thread, &resource, &title, &events, headers).await
        }
        Ok(BindOutcome::Switched {
            resource,
            previous,
            events,
        }) => {
            if let Some(events) = &events {
                stream::publish_model_events(
                    events,
                    [
                        json!({"type":"thread_changed","threadId":&thread,"previousThreadId":&previous}),
                    ],
                );
            }
            rename_and_publish(storage, &thread, &resource, &title, &events, headers).await
        }
        Err(error) => match error {
            CreateError::Denied => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            ),
            CreateError::Database(db_error) => {
                tracing::error!(%db_error, "controller thread rename failed");
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error renaming controller thread"}),
                    headers,
                )
            }
            other => native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":other.to_string()}),
                headers,
            ),
        },
    }
}

async fn rename_and_publish(
    storage: &ProjectReads,
    thread: &str,
    resource: &str,
    title: &str,
    events: &Option<Arc<Events>>,
    headers: &HeaderMap,
) -> Response {
    match rename_thread(&storage.pool, thread, resource, title).await {
        Ok(true) => {
            if let Some(events) = events {
                stream::publish_model_events(
                    events,
                    [json!({"type":"thread_title_updated","threadId":thread,"title":title})],
                );
            }
            native_json(StatusCode::OK, json!({"ok":true}), headers)
        }
        Ok(false) => native_json(StatusCode::OK, json!({"ok":true}), headers),
        Err(error) => failed(error, headers),
    }
}

async fn rename_thread(
    pool: &PgPool,
    thread: &str,
    resource: &str,
    title: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query_scalar::<_, String>(RENAME_THREAD_SQL)
        .bind(thread)
        .bind(resource)
        .bind(title)
        .fetch_optional(pool)
        .await?;
    Ok(row.is_some())
}

fn body_title(raw_body: Option<&[u8]>, headers: &HeaderMap) -> Result<String, Response> {
    let Some(bytes) = raw_body else {
        return Err(invalid_body("root", "object", "undefined", headers));
    };
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !content_type.contains("application/json") {
        return Err(invalid_body("root", "object", "undefined", headers));
    }
    let text = String::from_utf8_lossy(bytes);
    if text.trim().is_empty() {
        return Err(invalid_body("root", "object", "undefined", headers));
    }
    let value = match serde_json::from_slice::<Value>(bytes) {
        Ok(value) => value,
        Err(error) => {
            let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
            return Err(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"body","message":message}]}),
                headers,
            ));
        }
    };
    let Some(request) = value.as_object() else {
        return Err(invalid_body("root", "object", json_kind(&value), headers));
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
    use serde_json::json;
    use tokio::time::timeout;

    const PIN: &[u8] = include_bytes!("factory-controller-thread-rename-glm-original.json");

    fn capture() -> Value {
        serde_json::from_slice(PIN).expect("pin parses")
    }

    fn receipt(name: &str) -> Value {
        capture()["requests"]
            .as_array()
            .expect("request receipts")
            .iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("missing receipt {name}"))
            .clone()
    }

    async fn seed(pool: &PgPool) {
        for (id, resource, title) in [
            ("thread-rename-foreign", "local", "Foreign synthetic"),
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
                r#"INSERT INTO mastra_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
                   VALUES ($1,$2,$3,'{}'::jsonb,now(),now()) ON CONFLICT (id) DO NOTHING"#,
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
            request,
        )
        .await
    }

    struct ReplayContext<'a> {
        registry: &'a Arc<Registry>,
        database_url: &'a str,
    }

    async fn assert_receipt(
        context: &ReplayContext<'_>,
        name: &str,
        method: Method,
        path: &str,
        body: Option<&str>,
        content_type: Option<&str>,
        origin: &str,
    ) {
        let expected = receipt(name);
        let response = route_response(
            context.registry,
            context.database_url,
            method,
            path,
            body,
            content_type,
            origin,
        )
        .await;
        assert_eq!(
            u64::from(response.status().as_u16()),
            expected["status"].as_u64().expect("receipt status"),
            "{name} status"
        );
        assert_eq!(
            response.headers()[header::CONTENT_TYPE]
                .to_str()
                .expect("content type"),
            expected["contentType"]
                .as_str()
                .expect("receipt content type"),
            "{name} content type"
        );
        let bytes = to_bytes(response.into_body(), BODY_LIMIT)
            .await
            .expect("response body reads");
        let raw_body = String::from_utf8(bytes.to_vec()).expect("response body is utf-8");
        assert_eq!(
            raw_body,
            expected["rawBody"].as_str().expect("receipt raw body"),
            "{name} raw body"
        );
        let body: Value = serde_json::from_str(&raw_body).expect("receipt body is JSON");
        assert_eq!(body, expected["body"], "{name} body");
    }

    async fn row_snapshot(pool: &PgPool, thread_id: &str) -> Value {
        sqlx::query_scalar::<_, Value>(
            r#"SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata) ORDER BY id),'[]'::json) FROM mastra_threads WHERE id=$1"#,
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

    #[tokio::test]
    #[ignore]
    async fn replay_captured_thread_rename_receipts() {
        let port = std::env::var("REPLAY_PGPORT").unwrap_or_else(|_| "54339".to_owned());
        let database_url =
            format!("postgres://factory:factory@127.0.0.1:{port}/scarlett_rust_parity");
        assert_disposable_database_url(&database_url.replacen(":factory@", "@", 1));
        ensure_schema().await;
        let storage = storage_at(&database_url);
        seed(&storage.pool).await;
        let (_shutdown, shutdown) = tokio::sync::watch::channel(false);
        let registry = Arc::new(Registry::new(shutdown));
        let origin = "http://127.0.0.1:4127";
        let context = ReplayContext {
            registry: &registry,
            database_url: &database_url,
        };
        let sessions = "/api/agent-controller/code/sessions";
        let live = "thread-rename-live";
        let live_thread = format!("{sessions}/{live}/threads/{live}");
        let create_body = serde_json::to_string(&json!({
            "resourceId":"local",
            "sessionId":live,
            "threadId":live
        }))
        .expect("session body serializes");
        assert_receipt(
            &context,
            "session-create",
            Method::POST,
            sessions,
            Some(&create_body),
            Some("application/json"),
            origin,
        )
        .await;

        let before = row_snapshot(&storage.pool, live).await;
        assert_eq!(before, capture()["rows"]["renameLiveBefore"]);
        let stream_path = format!("{sessions}/{live}/stream?displayState=false");
        let stream_response = route_response(
            &registry,
            &database_url,
            Method::GET,
            &stream_path,
            None,
            None,
            origin,
        )
        .await;
        assert_eq!(stream_response.status().as_u16(), 200, "stream opens");
        let event_task = tokio::spawn(captured_events(stream_response.into_body(), 7));

        for (name, title) in [
            ("rename-own", "Renamed live"),
            ("rename-empty", ""),
            ("rename-whitespace", "   "),
        ] {
            let body =
                serde_json::to_string(&json!({"title":title})).expect("rename body serializes");
            assert_receipt(
                &context,
                name,
                Method::PUT,
                &live_thread,
                Some(&body),
                Some("application/json"),
                origin,
            )
            .await;
        }
        let overlong = "O".repeat(5000);
        let overlong_body = serde_json::to_string(&json!({"title":overlong}))
            .expect("overlong rename body serializes");
        assert_receipt(
            &context,
            "rename-overlong",
            Method::PUT,
            &live_thread,
            Some(&overlong_body),
            Some("application/json"),
            origin,
        )
        .await;
        assert_eq!(
            row_snapshot(&storage.pool, live).await,
            capture()["rows"]["renameLiveAfter"]
        );

        assert_eq!(
            row_snapshot(&storage.pool, "thread-rename-foreign").await,
            capture()["rows"]["foreignBefore"]
        );
        for (name, title) in [
            ("rename-foreign-1", "Renamed foreign"),
            ("rename-foreign-2", "Renamed foreign 2"),
        ] {
            let body = serde_json::to_string(&json!({"title":title}))
                .expect("foreign rename body serializes");
            assert_receipt(
                &context,
                name,
                Method::PUT,
                &format!("{sessions}/{live}/threads/thread-rename-foreign"),
                Some(&body),
                Some("application/json"),
                origin,
            )
            .await;
            if name == "rename-foreign-1" {
                assert_eq!(
                    row_snapshot(&storage.pool, "thread-rename-foreign").await,
                    capture()["rows"]["foreignAfterFirst"]
                );
            }
        }
        assert_eq!(
            row_snapshot(&storage.pool, "thread-rename-foreign").await,
            capture()["rows"]["foreignAfter"]
        );

        let invalid = [
            ("title-missing", "{}"),
            ("title-null", r#"{"title":null}"#),
            ("title-number", r#"{"title":17}"#),
            ("title-boolean", r#"{"title":true}"#),
            ("title-array", r#"{"title":["x"]}"#),
            ("title-object", r#"{"title":{}}"#),
            ("root-null", "null"),
            ("root-array", "[]"),
            ("root-string", "\"x\""),
            ("root-number", "17"),
            ("root-boolean", "true"),
            ("malformed-json", "{"),
            ("empty-body", ""),
        ];
        for (name, body) in invalid {
            assert_receipt(
                &context,
                name,
                Method::PUT,
                &live_thread,
                Some(body),
                Some("application/json"),
                origin,
            )
            .await;
        }
        assert_receipt(
            &context,
            "plain-content-type",
            Method::PUT,
            &live_thread,
            Some("{"),
            Some("text/plain"),
            origin,
        )
        .await;
        for (name, session, thread, body) in [
            ("unknown-controller", live, live, r#"{"title":"x"}"#),
            (
                "unknown-thread",
                live,
                "thread-rename-ghost",
                r#"{"title":"x"}"#,
            ),
            (
                "unowned-thread",
                live,
                "thread-rename-unowned",
                r#"{"title":"x"}"#,
            ),
            (
                "never-started",
                "thread-rename-never",
                "thread-rename-never",
                r#"{"title":"x"}"#,
            ),
            (
                "unreachable-session",
                "thread-rename-unreachable",
                "thread-rename-unreachable",
                r#"{"title":"x"}"#,
            ),
            (
                "unreachable-malformed",
                "thread-rename-unreachable",
                "thread-rename-unreachable",
                "{",
            ),
        ] {
            let controller = if name == "unknown-controller" {
                "unknown"
            } else {
                "code"
            };
            let path =
                format!("/api/agent-controller/{controller}/sessions/{session}/threads/{thread}");
            assert_receipt(
                &context,
                name,
                Method::PUT,
                &path,
                Some(body),
                Some("application/json"),
                origin,
            )
            .await;
            if name == "unowned-thread" {
                assert_eq!(
                    row_snapshot(&storage.pool, "thread-rename-unowned").await,
                    capture()["rows"]["unownedAfter"]
                );
            }
        }
        assert_receipt(
            &context,
            "session-scope",
            Method::PUT,
            &format!("{live_thread}?sessionScope=retired"),
            Some(r#"{"title":"x"}"#),
            Some("application/json"),
            origin,
        )
        .await;
        assert_receipt(
            &context,
            "foreign-origin",
            Method::PUT,
            &live_thread,
            Some(r#"{"title":"x"}"#),
            Some("application/json"),
            "https://foreign.example",
        )
        .await;

        let events = timeout(Duration::from_secs(15), event_task)
            .await
            .expect("event reader finishes")
            .expect("event reader joins");
        assert_eq!(events, capture()["events"].as_array().unwrap().clone());
    }
}
