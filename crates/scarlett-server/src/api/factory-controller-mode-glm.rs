use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::Row;

use super::{
    ProjectReads, Registry, controller_not_found, native_json, session_not_started, stream,
};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
};

const MODES: &[&str] = &["build"];

pub(super) async fn switch(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let mode_id = body
        .and_then(|value| value.get("modeId"))
        .and_then(Value::as_str);
    let Some(mode_id) = mode_id else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"modeId","message":"Invalid input: expected string, received undefined"}]}),
            headers,
        );
    };
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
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
        Ok(Some(resource)) => resource,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    };
    let live_thread = registry.thread_for(&session_id).await;
    let thread_id = match live_thread.as_deref() {
        Some(thread) => thread,
        None => session_id.as_ref(),
    };
    let stored_thread =
        sqlx::query("SELECT 1 FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2")
            .bind(thread_id)
            .bind(&resource)
            .fetch_optional(&storage.pool)
            .await;
    match stored_thread {
        Ok(Some(_)) => {}
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    }
    if !MODES.contains(&mode_id) {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":format!("Mode not found: {mode_id}")}),
            headers,
        );
    }
    let changed = match persist_mode(&storage.pool, thread_id, &resource, mode_id).await {
        Ok(previous) => mode_event(mode_id, &previous),
        Err(sqlx::Error::RowNotFound) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    };
    match registry.open_stream(storage, &session_id).await {
        Ok(Some(events)) => stream::publish_model_events(&events, [changed]),
        Ok(None) => {}
        Err(error) => tracing::debug!(%error, "controller mode event unavailable"),
    }
    native_json(StatusCode::OK, acknowledgement(), headers)
}

pub(super) fn method_not_found() -> Response {
    let mut response = Response::new(Body::from("404 Not Found"));
    *response.status_mut() = StatusCode::NOT_FOUND;
    response
}

async fn persist_mode(
    pool: &sqlx::PgPool,
    thread_id: &str,
    resource: &str,
    mode_id: &str,
) -> Result<String, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    let prior = sqlx::query(
        "SELECT metadata FROM scarlett_threads WHERE id = $1 AND \"resourceId\" = $2 FOR UPDATE",
    )
    .bind(thread_id)
    .bind(resource)
    .fetch_optional(&mut *transaction)
    .await?;
    let Some(prior) = prior else {
        return Err(sqlx::Error::RowNotFound);
    };
    let metadata: Value = prior.try_get("metadata")?;
    let previous = match metadata.get("currentModeId").and_then(Value::as_str) {
        Some(mode) => mode.to_owned(),
        None => "build".to_owned(),
    };
    sqlx::query(r#"WITH stamp AS (SELECT date_trunc('milliseconds', clock_timestamp()) AS at)
        UPDATE scarlett_threads SET metadata = (CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END) || $3::jsonb,
        "updatedAt" = at AT TIME ZONE 'UTC', "updatedAtZ" = at FROM stamp WHERE id = $1 AND "resourceId" = $2"#)
        .bind(thread_id)
        .bind(resource)
        .bind(json!({"currentModeId":mode_id}))
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(previous)
}

fn mode_event(mode_id: &str, previous_mode_id: &str) -> Value {
    json!({"type":"mode_changed","modeId":mode_id,"previousModeId":previous_mode_id})
}

fn acknowledgement() -> Value {
    json!({"ok":true})
}

fn storage_failure(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error switching controller mode"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use axum::{
        body::{Body, to_bytes},
        extract::State,
        http::{Method, Request},
    };
    use futures_util::StreamExt;
    use scarlett_runtime::live_sessions::live_runs::LiveRunRegistry;
    use serde_json::{Value, json};
    use tokio::time::timeout;

    use super::{acknowledgement, mode_event};

    const CAPTURE: &str =
        include_str!("../../../../rust/parity/factory-controller-mode-original.json");

    fn capture() -> Value {
        serde_json::from_str(CAPTURE).expect("capture parses")
    }

    fn receipt(name: &str) -> Value {
        capture()["requests"]
            .as_array()
            .expect("request receipts")
            .iter()
            .find(|request| request["name"] == name)
            .unwrap_or_else(|| panic!("missing receipt {name}"))
            .clone()
    }

    async fn response(
        registry: &Arc<super::super::Registry>,
        live_runs: &Arc<LiveRunRegistry>,
        method: Method,
        path: &str,
        input: Option<Value>,
        origin: &str,
    ) -> axum::response::Response {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "127.0.0.1:4127")
            .header("origin", origin);
        let body = match input {
            Some(value) => {
                builder = builder.header("content-type", "application/json");
                Body::from(serde_json::to_vec(&value).expect("request body serializes"))
            }
            None => Body::empty(),
        };
        let request = builder.body(body).expect("request builds");
        super::super::handle(
            State(crate::units::original::Original::Disabled),
            axum::Extension(super::super::test_support::storage()),
            axum::Extension(Arc::clone(registry)),
            axum::Extension(Arc::clone(live_runs)),
            request,
        )
        .await
    }

    async fn assert_receipt(
        registry: &Arc<super::super::Registry>,
        live_runs: &Arc<LiveRunRegistry>,
        name: &str,
        method: Method,
        path: &str,
        input: Option<Value>,
        origin: &str,
    ) -> Value {
        let expected = receipt(name);
        let response = response(registry, live_runs, method, path, input, origin).await;
        let status = u64::from(response.status().as_u16());
        let body = to_bytes(response.into_body(), super::super::BODY_LIMIT)
            .await
            .expect("response body reads");
        let body_text = String::from_utf8(body.to_vec()).expect("response body is utf-8");
        assert_eq!(
            body_text,
            expected["bodyText"].as_str().expect("receipt body text"),
            "{name} body text"
        );
        let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        assert_eq!(
            status,
            expected["status"].as_u64().expect("receipt status"),
            "{name}"
        );
        assert_eq!(body, expected["body"], "{name}");
        body
    }

    #[test]
    fn captured_mode_switch_matches_acknowledgement_and_stream_event() {
        let capture = capture();
        let request = capture["requests"]
            .as_array()
            .expect("request receipts")
            .iter()
            .find(|request| request["name"] == "switch-build")
            .expect("switch receipt");
        assert_eq!(request["status"], 200);
        assert_eq!(request["bodyText"], r#"{"ok":true}"#);
        assert_eq!(acknowledgement(), request["body"]);
        let event = capture["events"]
            .as_array()
            .expect("stream events")
            .first()
            .expect("mode event");
        assert_eq!(mode_event("build", "build"), *event);
        assert_eq!(
            capture["storedRows"][0]["metadata"]["currentModeId"],
            "build"
        );
    }

    #[tokio::test]
    #[ignore = "needs the disposable PostgreSQL database"]
    async fn captured_mode_routes_match_recorded_receipts() {
        super::super::test_support::assert_disposable_database_url(
            "postgres://factory@127.0.0.1:54339/scarlett_rust_parity",
        );
        super::super::test_support::ensure_schema().await;
        let (_shutdown, shutdown) = tokio::sync::watch::channel(false);
        let registry = Arc::new(super::super::Registry::new(shutdown));
        let live_runs = Arc::new(LiveRunRegistry::default());
        let origin = "http://127.0.0.1:4127";
        let session = "/api/agent-controller/code/sessions/mode-oracle-session";

        assert_receipt(
            &registry,
            &live_runs,
            "modes",
            Method::GET,
            "/api/agent-controller/code/modes",
            None,
            origin,
        )
        .await;
        assert_receipt(
            &registry,
            &live_runs,
            "create",
            Method::POST,
            "/api/agent-controller/code/sessions",
            Some(json!({
                "sessionId":"mode-oracle-session",
                "resourceId":"local",
                "threadId":"mode-oracle-thread"
            })),
            origin,
        )
        .await;

        let before = response(&registry, &live_runs, Method::GET, session, None, origin).await;
        let before_status = before.status().as_u16();
        let before_bytes = to_bytes(before.into_body(), super::super::BODY_LIMIT)
            .await
            .expect("before-state body reads");
        let before: Value = serde_json::from_slice(&before_bytes).expect("before state parses");
        assert_eq!(
            before_status,
            capture()["before"]["status"].as_u64().unwrap() as u16
        );
        assert_eq!(before["modeId"], capture()["before"]["modeId"]);

        assert_receipt(
            &registry,
            &live_runs,
            "get-mode",
            Method::GET,
            &format!("{session}/mode"),
            None,
            origin,
        )
        .await;
        assert_receipt(
            &registry,
            &live_runs,
            "put-mode",
            Method::PUT,
            &format!("{session}/mode"),
            Some(json!({"modeId":"build"})),
            origin,
        )
        .await;

        let stream_response = response(
            &registry,
            &live_runs,
            Method::GET,
            &format!("{session}/stream?displayState=false"),
            None,
            origin,
        )
        .await;
        assert_eq!(stream_response.status().as_u16(), 200, "stream opens");
        let mut stream = Box::pin(stream_response.into_body().into_data_stream());
        let event_task = tokio::spawn(async move {
            let mut pending = String::new();
            loop {
                let chunk = timeout(Duration::from_secs(10), stream.next())
                    .await
                    .expect("mode event arrives before deadline")
                    .expect("stream remains open")
                    .expect("stream chunk reads");
                pending.push_str(&String::from_utf8_lossy(&chunk));
                while let Some(boundary) = pending.find("\n\n") {
                    let frame = pending[..boundary].to_owned();
                    pending.drain(..boundary + 2);
                    for line in frame.lines().filter_map(|line| line.strip_prefix("data:")) {
                        if let Ok(event) = serde_json::from_str::<Value>(line.trim())
                            && event["type"] == "mode_changed"
                        {
                            return event;
                        }
                    }
                }
            }
        });

        assert_receipt(
            &registry,
            &live_runs,
            "switch-build",
            Method::POST,
            &format!("{session}/mode"),
            Some(json!({"modeId":"build"})),
            origin,
        )
        .await;
        assert_eq!(
            timeout(Duration::from_secs(10), event_task)
                .await
                .expect("event task finishes")
                .expect("event task joins"),
            capture()["events"][0]
        );

        let after_build = response(&registry, &live_runs, Method::GET, session, None, origin).await;
        let after_build_status = after_build.status().as_u16();
        let after_build_bytes = to_bytes(after_build.into_body(), super::super::BODY_LIMIT)
            .await
            .expect("after-build body reads");
        let after_build: Value =
            serde_json::from_slice(&after_build_bytes).expect("after-build state parses");
        let transition = &capture()["transitions"][0];
        assert_eq!(
            after_build_status,
            transition["status"].as_u64().unwrap() as u16
        );
        assert_eq!(after_build["modeId"], transition["modeIdAfter"]);

        assert_receipt(
            &registry,
            &live_runs,
            "invalid-mode",
            Method::POST,
            &format!("{session}/mode"),
            Some(json!({"modeId":"invalid-mode-sentinel"})),
            origin,
        )
        .await;
        let after_invalid =
            response(&registry, &live_runs, Method::GET, session, None, origin).await;
        let after_invalid_status = after_invalid.status().as_u16();
        let after_invalid_bytes = to_bytes(after_invalid.into_body(), super::super::BODY_LIMIT)
            .await
            .expect("after-invalid body reads");
        let after_invalid: Value =
            serde_json::from_slice(&after_invalid_bytes).expect("after-invalid state parses");
        assert_eq!(
            after_invalid_status,
            capture()["stateAfterInvalidMode"]["status"]
                .as_u64()
                .unwrap() as u16
        );
        assert_eq!(
            after_invalid["modeId"],
            capture()["stateAfterInvalidMode"]["modeId"]
        );

        assert_receipt(
            &registry,
            &live_runs,
            "invalid-body-missing",
            Method::POST,
            &format!("{session}/mode"),
            Some(json!({})),
            origin,
        )
        .await;
        assert_receipt(
            &registry,
            &live_runs,
            "invalid-body-type",
            Method::POST,
            &format!("{session}/mode"),
            Some(json!({"modeId":17})),
            origin,
        )
        .await;
        assert_receipt(
            &registry,
            &live_runs,
            "never-started",
            Method::POST,
            "/api/agent-controller/code/sessions/mode-oracle-never-started/mode",
            Some(json!({"modeId":"build"})),
            origin,
        )
        .await;
        assert_receipt(
            &registry,
            &live_runs,
            "unknown-controller",
            Method::POST,
            "/api/agent-controller/missing/sessions/mode-oracle-session/mode",
            Some(json!({"modeId":"build"})),
            origin,
        )
        .await;
        assert_receipt(
            &registry,
            &live_runs,
            "unknown-controller-invalid-body",
            Method::POST,
            "/api/agent-controller/missing/sessions/mode-oracle-session/mode",
            Some(json!({})),
            origin,
        )
        .await;
        assert_receipt(
            &registry,
            &live_runs,
            "session-scope",
            Method::POST,
            &format!("{session}/mode?sessionScope=legacy"),
            Some(json!({"modeId":"build"})),
            origin,
        )
        .await;
        assert_receipt(
            &registry,
            &live_runs,
            "foreign-origin",
            Method::POST,
            &format!("{session}/mode"),
            Some(json!({"modeId":"build"})),
            "https://foreign.example",
        )
        .await;

        let persisted = sqlx::query(
            r#"SELECT id, "resourceId", title, metadata FROM scarlett_threads WHERE id = $1"#,
        )
        .bind("mode-oracle-thread")
        .fetch_one(&super::super::test_support::storage().pool)
        .await
        .expect("mode thread persists");
        use sqlx::Row;
        let persisted = json!({
            "id": persisted.try_get::<String, _>("id").expect("thread id"),
            "resourceId": persisted.try_get::<String, _>("resourceId").expect("resource id"),
            "title": persisted.try_get::<String, _>("title").expect("title"),
            "metadata": persisted.try_get::<Value, _>("metadata").expect("metadata")
        });
        assert_eq!(persisted, capture()["storedRows"][0]);
    }
}
