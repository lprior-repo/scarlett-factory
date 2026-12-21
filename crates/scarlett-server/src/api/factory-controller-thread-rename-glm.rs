use std::sync::Arc;

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use super::lifecycle::{BindOutcome, CreateError};
use super::stream::Events;
use super::{
    ProjectReads, Registry, controller_not_found, json_kind, native_json, session_not_started, stream,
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
    rename_and_publish(storage, registry, &session, &thread, &resource, &title, headers).await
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
    match rename_session_started(registry, &mut *tx, session, resource).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(StatusCode::NOT_FOUND, session_not_started(session), headers);
        }
        Err(error) => return failed(error, headers),
    }
    match rename_thread(&mut *tx, thread, resource, title).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":format!("Thread not found: {thread}")}),
                headers,
            );
        }
        Err(error) => return failed(error, headers),
    }
    let prepared = match registry
        .prepare_thread_binding(storage, session, resource, thread, &mut *tx)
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
        .commit_with(tx, move |outcome| publish_rename_outcome(outcome, &thread, &title))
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
        BindOutcome::NotStarted => {}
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

    const PIN: &[u8] = include_bytes!(
        "../../../../rust/parity/factory-controller-thread-rename-glm-original.json"
    );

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
        sqlx::query("ALTER TABLE scarlett_threads DROP CONSTRAINT IF EXISTS thread_rename_retry_guard")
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
            ("thread-rename-concurrent-a", "local", "Concurrent A original"),
            ("thread-rename-concurrent-b", "local", "Concurrent B original"),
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
            context.live_runs,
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
        for (id, title, metadata) in [
            (
                "thread-rename-cold",
                "Cold original",
                json!({"factorySessionId":"thread-rename-cold"}),
            ),
            (
                "thread-rename-cold-denied",
                "Cold denied original",
                json!({"factorySessionId":"another-cold-session"}),
            ),
            (
                "thread-rename-binding-denied",
                "Binding denied original",
                json!({"factorySessionId":"another-live-session"}),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
                   VALUES ($1,'local',$2,$3,now(),now())
                   ON CONFLICT (id) DO UPDATE SET title = EXCLUDED.title, metadata = EXCLUDED.metadata"#,
            )
            .bind(id)
            .bind(title)
            .bind(metadata)
            .execute(&storage.pool)
            .await
            .expect("seed binding failure thread");
        }
        let (_shutdown, shutdown) = tokio::sync::watch::channel(false);
        let registry = Arc::new(Registry::new(shutdown));
        let live_runs = Arc::new(LiveRunRegistry::default());
        let origin = "http://127.0.0.1:4127";
        let sessions = "/api/agent-controller/code/sessions";
        let cold_failed_rename = route_response(
            &registry,
            &live_runs,
            &database_url,
            Method::PUT,
            &format!("{sessions}/thread-rename-cold/threads/thread-rename-cold-denied"),
            Some(r#"{"title":"Must roll back cold rename"}"#),
            Some("application/json"),
            origin,
        )
        .await;
        assert_eq!(cold_failed_rename.status().as_u16(), 500);
        assert_eq!(
            row_snapshot(&storage.pool, "thread-rename-cold-denied").await[0]["title"],
            "Cold denied original"
        );
        assert_eq!(registry.thread_for("thread-rename-cold").await, None);
        let context = ReplayContext {
            registry: &registry,
            live_runs: &live_runs,
            database_url: &database_url,
        };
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
        sqlx::query(
            "ALTER TABLE scarlett_threads ADD CONSTRAINT thread_rename_retry_guard CHECK (id <> 'thread-rename-retry' OR title = 'Retry original')",
        )
        .execute(&storage.pool)
        .await
        .expect("install retry guard");
        let stream_path = format!("{sessions}/{live}/stream?displayState=false");
        let stream_response = route_response(
            &registry,
            &live_runs,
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

        let failed_binding_rename = route_response(
            &registry,
            &live_runs,
            &database_url,
            Method::PUT,
            &format!("{sessions}/{live}/threads/thread-rename-binding-denied"),
            Some(r#"{"title":"Must roll back binding failure"}"#),
            Some("application/json"),
            origin,
        )
        .await;
        assert_eq!(failed_binding_rename.status().as_u16(), 500);
        assert_eq!(registry.thread_for(live).await.as_deref(), Some(live));
        assert_eq!(
            row_snapshot(&storage.pool, "thread-rename-binding-denied").await[0]["title"],
            "Binding denied original"
        );

        let failed_rename = route_response(
            &registry,
            &live_runs,
            &database_url,
            Method::PUT,
            &format!("{sessions}/{live}/threads/thread-rename-retry"),
            Some(r#"{"title":"Retry succeeds"}"#),
            Some("application/json"),
            origin,
        )
        .await;
        assert_eq!(failed_rename.status().as_u16(), 500);
        assert_eq!(registry.thread_for(live).await.as_deref(), Some(live));
        assert_eq!(
            row_snapshot(&storage.pool, "thread-rename-retry").await[0]["title"],
            "Retry original"
        );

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
        assert_eq!(
            events.len(),
            capture()["events"].as_array().unwrap().len()
        );
        let initial_latest = events
            .iter()
            .rev()
            .find(|event| event["type"] == "thread_title_updated")
            .expect("successful rename event is captured");
        let initial_latest_thread = initial_latest["threadId"]
            .as_str()
            .expect("successful rename event includes its thread id");
        assert_eq!(
            initial_latest["title"],
            row_snapshot(&storage.pool, initial_latest_thread).await[0]["title"]
        );
        sqlx::query("ALTER TABLE scarlett_threads DROP CONSTRAINT thread_rename_retry_guard")
            .execute(&storage.pool)
            .await
            .expect("remove retry guard");
        let retry_stream = route_response(
            &registry,
            &live_runs,
            &database_url,
            Method::GET,
            &stream_path,
            None,
            None,
            origin,
        )
        .await;
        assert_eq!(retry_stream.status().as_u16(), 200, "retry stream opens");
        let retry_event_task = tokio::spawn(captured_events(retry_stream.into_body(), 2));
        let retried_rename = route_response(
            &registry,
            &live_runs,
            &database_url,
            Method::PUT,
            &format!("{sessions}/{live}/threads/thread-rename-retry"),
            Some(r#"{"title":"Retry succeeds"}"#),
            Some("application/json"),
            origin,
        )
        .await;
        assert_eq!(retried_rename.status().as_u16(), 200);
        assert_eq!(
            row_snapshot(&storage.pool, "thread-rename-retry").await[0]["title"],
            "Retry succeeds"
        );
        assert_eq!(
            registry.thread_for(live).await.as_deref(),
            Some("thread-rename-retry")
        );
        let retry_events = timeout(Duration::from_secs(15), retry_event_task)
            .await
            .expect("retry event reader finishes")
            .expect("retry event reader joins");
        assert_eq!(retry_events.len(), 2);
        assert_eq!(
            retry_events[0],
            json!({
                "type":"thread_changed",
                "threadId":"thread-rename-retry",
                "previousThreadId":"thread-rename-foreign"
            })
        );
        assert_eq!(
            retry_events[1],
            json!({
                "type":"thread_title_updated",
                "threadId":"thread-rename-retry",
                "title":"Retry succeeds"
            })
        );
        assert_eq!(
            row_snapshot(&storage.pool, "thread-rename-retry").await[0]["title"],
            "Retry succeeds"
        );
        let concurrency_stream = route_response(
            &registry,
            &live_runs,
            &database_url,
            Method::GET,
            &stream_path,
            None,
            None,
            origin,
        )
        .await;
        assert_eq!(concurrency_stream.status().as_u16(), 200);
        let concurrency_event_task = tokio::spawn(captured_events(concurrency_stream.into_body(), 4));
        let concurrent_a_path = format!("{sessions}/{live}/threads/thread-rename-concurrent-a");
        let concurrent_b_path = format!("{sessions}/{live}/threads/thread-rename-concurrent-b");
        let concurrent_a = route_response(
            &registry,
            &live_runs,
            &database_url,
            Method::PUT,
            &concurrent_a_path,
            Some(r#"{"title":"Concurrent A"}"#),
            Some("application/json"),
            origin,
        );
        let concurrent_b = route_response(
            &registry,
            &live_runs,
            &database_url,
            Method::PUT,
            &concurrent_b_path,
            Some(r#"{"title":"Concurrent B"}"#),
            Some("application/json"),
            origin,
        );
        let (response_a, response_b) = tokio::join!(concurrent_a, concurrent_b);
        assert_eq!(response_a.status().as_u16(), 200);
        assert_eq!(response_b.status().as_u16(), 200);
        let concurrent_events = timeout(Duration::from_secs(15), concurrency_event_task)
            .await
            .expect("concurrency event reader finishes")
            .expect("concurrency event reader joins");
        assert_eq!(concurrent_events.len(), 4);
        for pair in concurrent_events.chunks_exact(2) {
            assert_eq!(pair[0]["type"], "thread_changed");
            assert_eq!(pair[1]["type"], "thread_title_updated");
            assert_eq!(pair[0]["threadId"], pair[1]["threadId"]);
        }
        let latest_thread = concurrent_events[2]["threadId"]
            .as_str()
            .expect("latest switch includes its thread id");
        assert_eq!(registry.thread_for(live).await.as_deref(), Some(latest_thread));
        let latest_title = concurrent_events[3]["title"]
            .as_str()
            .expect("latest title event includes its title");
        assert_eq!(
            row_snapshot(&storage.pool, latest_thread).await[0]["title"],
            latest_title
        );
    }
}
