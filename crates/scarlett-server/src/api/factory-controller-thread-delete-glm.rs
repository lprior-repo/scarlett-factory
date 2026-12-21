use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::json;

use super::stream::Events;
use super::{ProjectReads, Registry, controller_not_found, native_json, session_not_started};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
};

const THREAD_RESOURCE_SQL: &str = r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1"#;

const RESOURCE_HAS_THREAD_SQL: &str =
    r#"SELECT 1 FROM scarlett_threads WHERE "resourceId" = $1 LIMIT 1"#;

const DELETE_MESSAGES_SQL: &str = r#"DELETE FROM scarlett_messages WHERE thread_id = $1"#;

const VECTOR_TABLES_SQL: &str = r#"SELECT tablename FROM pg_tables
        WHERE schemaname = $1
        AND (tablename = 'memory_messages' OR tablename LIKE 'memory_messages_%')"#;

const BEGIN_READ_COMMITTED: &str = "BEGIN ISOLATION LEVEL READ COMMITTED";

const DELETE_OWNED_THREAD_SQL: &str =
    r#"DELETE FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2"#;

pub(super) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller_id: &str,
    session_id: &str,
    thread_id: &str,
    headers: &HeaderMap,
) -> Response {
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    let thread_id = hono_decode_component(thread_id);
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let integrations = storage.integrations;
    let live_resource = registry.resource_for(&session_id).await;
    let live_thread = registry.thread_for(&session_id).await;
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) => resource,
        Ok(None) => return session_not_found(headers),
        Err(error) => return storage_error(error, headers),
    };
    if live_resource.is_none() {
        match recoverable(&storage.pool, &session_id, &resource).await {
            Ok(true) => {}
            Ok(false) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    session_not_started(&session_id),
                    headers,
                );
            }
            Err(error) => return storage_error(error, headers),
        }
    }
    match delete_owned_thread(&storage.pool, &thread_id, &resource).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": format!("Thread not found: {thread_id}")}),
                headers,
            );
        }
        Err(error) => return storage_error(error, headers),
    }
    let cleared = live_thread.as_deref() == Some(thread_id.as_ref());
    if cleared {
        registry.clear_thread_binding(&session_id, &thread_id).await;
    }
    if let Some(events) = registry.stream_for(&session_id).await {
        publish_thread_deleted(&events, cleared, &thread_id);
    }
    native_json(StatusCode::OK, json!({"ok": true}), headers)
}

fn session_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Session not found"}),
        headers,
    )
}

fn storage_error(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller thread delete storage failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "error deleting controller thread"}),
        headers,
    )
}

async fn recoverable(
    pool: &sqlx::PgPool,
    session_id: &str,
    resource: &str,
) -> Result<bool, sqlx::Error> {
    let bound = sqlx::query_scalar::<_, Option<String>>(THREAD_RESOURCE_SQL)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
    match bound {
        Some(resource) => Ok(resource.is_some()),
        None => Ok(sqlx::query_scalar::<_, i32>(RESOURCE_HAS_THREAD_SQL)
            .bind(resource)
            .fetch_optional(pool)
            .await?
            .is_some()),
    }
}

async fn delete_owned_thread(
    pool: &sqlx::PgPool,
    thread_id: &str,
    resource: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin_with(BEGIN_READ_COMMITTED).await?;
    let deleted = sqlx::query(DELETE_OWNED_THREAD_SQL)
        .bind(thread_id)
        .bind(resource)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if deleted == 0 {
        tx.rollback().await?;
        return Ok(false);
    }
    sqlx::query(DELETE_MESSAGES_SQL)
        .bind(thread_id)
        .execute(&mut *tx)
        .await?;
    let tables = sqlx::query_scalar::<_, String>(VECTOR_TABLES_SQL)
        .bind("public")
        .fetch_all(&mut *tx)
        .await?;
    for table in tables {
        sqlx::query(&format!(
            "DELETE FROM {table} WHERE metadata->>'thread_id' = $1"
        ))
        .bind(thread_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(true)
}

fn publish_thread_deleted(events: &Events, cleared: bool, thread_id: &str) {
    let deleted = json!({"type": "thread_deleted", "threadId": thread_id});
    if cleared {
        let queued = json!({"type": "follow_up_queued", "count": 0});
        super::stream::publish_model_events(events, [queued, deleted]);
    } else {
        super::stream::publish_model_events(events, [deleted]);
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{registry, storage};
    use super::*;
    use crate::units::factory_scarlett_api_agent_controller::BODY_LIMIT;
    use axum::{
        body::{Body, to_bytes},
        extract::{Extension, State},
        http::{Method, Request, header},
    };
    use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
    use serde_json::Value;
    use std::sync::Arc;

    const PIN: &[u8] =
        include_bytes!("../../../../rust/parity/rust-controller-thread-delete-glm-original.json");

    fn capture() -> Value {
        serde_json::from_slice(PIN).expect("pin parses")
    }

    fn rows() -> Vec<Value> {
        capture()["requests"].as_array().expect("requests").clone()
    }

    async fn route_response(
        registry: &Arc<Registry>,
        live_runs: &Arc<LiveRunRegistry>,
        uri: &str,
        origin: Option<&str>,
    ) -> Response {
        let mut builder = Request::builder()
            .method(Method::DELETE)
            .uri(uri)
            .header(header::HOST, "127.0.0.1:4127");
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        super::super::handle(
            State(super::super::Original::Disabled),
            Extension(storage()),
            Extension(Arc::clone(registry)),
            Extension(Arc::clone(live_runs)),
            builder.body(Body::empty()).expect("request builds"),
        )
        .await
    }

    async fn assert_response_receipt(name: &str, response: Response) {
        let expected = rows()
            .iter()
            .find(|row| row["name"] == name)
            .cloned()
            .expect("pinned case");
        assert_eq!(
            u64::from(response.status().as_u16()),
            expected["status"],
            "{name}"
        );
        assert_eq!(
            response.headers()[header::CONTENT_TYPE]
                .to_str()
                .expect("content type"),
            expected["contentType"],
            "{name} content type"
        );
        let bytes = to_bytes(response.into_body(), BODY_LIMIT)
            .await
            .expect("body reads");
        let body = String::from_utf8(bytes.to_vec()).expect("body is utf-8");
        if let Some(raw) = expected["raw"].as_str() {
            assert_eq!(body, raw, "{name} raw body");
        } else {
            assert_eq!(
                serde_json::from_str::<Value>(&body).expect("JSON body"),
                expected["body"],
                "{name} body"
            );
        }
    }

    async fn assert_route_receipt(
        registry: &Arc<Registry>,
        live_runs: &Arc<LiveRunRegistry>,
        name: &str,
        uri: &str,
        origin: Option<&str>,
    ) {
        assert_response_receipt(name, route_response(registry, live_runs, uri, origin).await).await;
    }

    async fn next_stream_value(
        subscription: &mut scarlett_runtime::stream::session_sse::SessionSseSubscription,
    ) -> Value {
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            std::future::poll_fn(|context| {
                subscription.poll_frame(std::time::Instant::now(), context)
            }),
        )
        .await
        .expect("captured stream frame arrives")
        .expect("captured stream remains open");
        let frame = frame.as_str().trim_end_matches("\n\n");
        if frame == ": connected" {
            Value::String(frame.to_owned())
        } else {
            serde_json::from_str(
                frame
                    .strip_prefix("data: ")
                    .expect("captured stream data frame"),
            )
            .expect("captured stream event parses")
        }
    }

    async fn assert_stream_prefix(
        subscription: &mut scarlett_runtime::stream::session_sse::SessionSseSubscription,
        expected: &[Value],
    ) {
        for expected in expected {
            assert_eq!(next_stream_value(subscription).await, *expected);
        }
    }

    async fn database_snapshot(pool: &sqlx::PgPool, omit_active: bool) -> Value {
        let mut snapshot = sqlx::query_scalar::<_, Value>(
            r#"SELECT json_build_object(
                'threads',(SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',"resourceId") ORDER BY id),'[]'::json) FROM scarlett_threads WHERE id LIKE 'td-glm-%' AND (NOT $1 OR id NOT LIKE 'td-glm-active%')),
                'messages',(SELECT COALESCE(json_agg(json_build_object('id',id,'threadId',thread_id) ORDER BY id),'[]'::json) FROM scarlett_messages WHERE thread_id LIKE 'td-glm-%' AND (NOT $1 OR thread_id NOT LIKE 'td-glm-active%')),
                'states',(SELECT COALESCE(json_agg(json_build_object('threadId',"threadId",'type',type) ORDER BY "threadId",type),'[]'::json) FROM scarlett_thread_state WHERE "threadId" LIKE 'td-glm-%' AND (NOT $1 OR "threadId" NOT LIKE 'td-glm-active%')) )"#,
        )
        .bind(omit_active)
        .fetch_one(pool)
        .await
        .expect("thread delete snapshot reads");
        let vectors = sqlx::query_scalar::<_, Option<String>>(
            "SELECT to_regclass('public.memory_messages')::text",
        )
        .fetch_one(pool)
        .await
        .expect("vector table lookup");
        let vector_rows = if vectors.is_some() {
            sqlx::query_scalar::<_, Value>(
                "SELECT COALESCE(json_agg(json_build_object('id',id,'threadId',metadata->>'thread_id') ORDER BY id),'[]'::json) FROM memory_messages WHERE metadata->>'thread_id' LIKE 'td-glm-%' AND (NOT $1 OR metadata->>'thread_id' NOT LIKE 'td-glm-active%')",
            )
            .bind(omit_active)
            .fetch_one(pool)
            .await
            .expect("vector rows snapshot reads")
        } else {
            Value::Array(Vec::new())
        };
        snapshot["vectors"] = vector_rows;
        snapshot
    }

    #[tokio::test]
    #[ignore = "needs the disposable PostgreSQL fixture lab"]
    async fn failures_match_the_pinned_thread_delete() {
        super::super::test_support::isolate_controller_fixture(
            "factory-controller-thread-delete-glm-fixtures.sql",
        )
        .await;
        let registry = Arc::new(registry());
        let live_runs = Arc::new(LiveRunRegistry::default());
        let cases = [
            (
                "delete_unknown_controller",
                "unknown",
                "td-glm-multi",
                "td-glm-multi",
            ),
            ("delete_foreign", "code", "td-glm-foreign", "td-glm-foreign"),
            (
                "delete_never_started",
                "code",
                "td-glm-never",
                "td-glm-live",
            ),
            (
                "delete_unknown_thread",
                "code",
                "td-glm-resume",
                "td-glm-nope",
            ),
            (
                "delete_owned_resource_mismatch",
                "code",
                "td-glm-resume",
                "td-glm-foreign",
            ),
            ("delete_resume", "code", "td-glm-resume", "td-glm-resume"),
        ];
        for (name, controller_id, session_id, thread_id) in cases {
            let uri = format!(
                "/api/agent-controller/{controller_id}/sessions/{session_id}/threads/{thread_id}"
            );
            assert_route_receipt(&registry, &live_runs, name, &uri, None).await;
        }
        let thread_count = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM scarlett_threads WHERE id LIKE 'td-glm-%'",
        )
        .fetch_one(&storage().pool)
        .await
        .expect("thread snapshot reads");
        assert_eq!(
            thread_count, 5,
            "only the recoverable thread is removed by the successful delete"
        );
    }

    #[tokio::test]
    #[ignore = "needs the disposable PostgreSQL fixture lab"]
    async fn bound_and_unbound_match_the_pinned_thread_delete() {
        super::super::test_support::isolate_controller_fixture(
            "factory-controller-thread-delete-glm-fixtures.sql",
        )
        .await;
        let rows = rows();
        let registry = Arc::new(registry());
        let live_runs = Arc::new(LiveRunRegistry::default());
        let storage = storage();
        assert_eq!(
            database_snapshot(&storage.pool, false).await,
            capture()["before"]
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            "application/json".parse().expect("header"),
        );
        for (name, session_id, thread_id, receipt_name) in [
            (
                "td-glm-live",
                "td-glm-live",
                "td-glm-live",
                "delete_setup_live",
            ),
            (
                "td-glm-multi",
                "td-glm-multi",
                "td-glm-multi",
                "delete_setup_multi",
            ),
            (
                "td-glm-active",
                "td-glm-active",
                "td-glm-active",
                "delete_active_setup",
            ),
        ] {
            let body = serde_json::json!({"resourceId":"local","sessionId":session_id,"threadId":thread_id});
            let response = super::super::lifecycle::handle(
                &registry,
                &storage,
                "code",
                Some(&body),
                false,
                &headers,
            )
            .await;
            assert_response_receipt(receipt_name, response).await;
            assert_eq!(name, session_id);
        }
        let live_events = registry
            .open_stream(&storage, "td-glm-live")
            .await
            .expect("live stream opens")
            .expect("live stream created");
        let mut live_subscription = live_events
            .subscribe(
                scarlett_runtime::stream::session_sse::SseView::Full,
                std::time::Instant::now(),
            )
            .expect("live stream subscribes");
        let multi_events = registry
            .open_stream(&storage, "td-glm-multi")
            .await
            .expect("multi stream opens")
            .expect("multi stream created");
        let mut multi_subscription = multi_events
            .subscribe(
                scarlett_runtime::stream::session_sse::SseView::Full,
                std::time::Instant::now(),
            )
            .expect("multi stream subscribes");
        let live_stream = rows
            .iter()
            .find(|row| row["name"] == "delete_bound_stream")
            .expect("live stream receipt");
        let multi_stream = rows
            .iter()
            .find(|row| row["name"] == "delete_unbound_stream")
            .expect("multi stream receipt");
        assert_eq!(
            next_stream_value(&mut live_subscription).await,
            live_stream["body"][0]
        );
        assert_route_receipt(
            &registry,
            &live_runs,
            "delete_bound",
            "/api/agent-controller/code/sessions/td-glm-live/threads/td-glm-live",
            None,
        )
        .await;
        assert_stream_prefix(
            &mut live_subscription,
            &[
                live_stream["body"][1].clone(),
                live_stream["body"][2].clone(),
            ],
        )
        .await;
        assert_eq!(registry.thread_for("td-glm-live").await, None);
        assert_eq!(
            next_stream_value(&mut multi_subscription).await,
            multi_stream["body"][0]
        );
        assert_route_receipt(
            &registry,
            &live_runs,
            "delete_unbound",
            "/api/agent-controller/code/sessions/td-glm-multi/threads/td-glm-extra",
            None,
        )
        .await;
        assert_stream_prefix(
            &mut multi_subscription,
            &[
                multi_stream["body"][1].clone(),
                multi_stream["body"][2].clone(),
            ],
        )
        .await;
        assert_eq!(
            registry.thread_for("td-glm-multi").await.as_deref(),
            Some("td-glm-multi")
        );
        assert!(registry.stream_for("td-glm-multi").await.is_some());
        assert_route_receipt(
            &registry,
            &live_runs,
            "delete_active_thread",
            "/api/agent-controller/code/sessions/td-glm-active/threads/td-glm-active",
            None,
        )
        .await;
        assert_route_receipt(
            &registry,
            &live_runs,
            "delete_active_redelete",
            "/api/agent-controller/code/sessions/td-glm-active/threads/td-glm-active",
            None,
        )
        .await;
        assert_route_receipt(
            &registry,
            &live_runs,
            "delete_resume",
            "/api/agent-controller/code/sessions/td-glm-resume/threads/td-glm-resume",
            None,
        )
        .await;
        let remaining = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM scarlett_threads WHERE id='td-glm-active')",
        )
        .fetch_one(&storage.pool)
        .await
        .expect("active thread snapshot reads");
        let messages = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM scarlett_messages WHERE thread_id='td-glm-active'",
        )
        .fetch_one(&storage.pool)
        .await
        .expect("active message snapshot reads");
        assert!(!remaining);
        assert_eq!(messages, 0);
        assert_eq!(
            registry.thread_for("td-glm-active").await,
            None,
            "a bound delete clears the active session thread"
        );
        assert_eq!(
            database_snapshot(&storage.pool, true).await,
            capture()["after"]
        );
    }

    #[tokio::test]
    #[ignore = "needs the disposable PostgreSQL fixture lab"]
    async fn route_guards_match_the_pinned_thread_delete() {
        super::super::test_support::isolate_controller_fixture(
            "factory-controller-thread-delete-glm-fixtures.sql",
        )
        .await;
        let registry = Arc::new(registry());
        let live_runs = Arc::new(LiveRunRegistry::default());
        let sessions = "/api/agent-controller/code/sessions";
        assert_route_receipt(
            &registry,
            &live_runs,
            "delete_removed_scope",
            &format!("{sessions}/td-glm-multi/threads/td-glm-multi?sessionScope=retired"),
            None,
        )
        .await;
        assert_route_receipt(
            &registry,
            &live_runs,
            "delete_remote_origin",
            &format!("{sessions}/td-glm-multi/threads/td-glm-multi"),
            Some("http://evil.example"),
        )
        .await;
        assert_route_receipt(
            &registry,
            &live_runs,
            "delete_empty_thread",
            &format!("{sessions}/td-glm-live/threads/"),
            None,
        )
        .await;
    }
}
