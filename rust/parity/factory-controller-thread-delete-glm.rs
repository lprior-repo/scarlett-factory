use std::time::Instant;

use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use factory_stream::session_sse::{EventFrames, SseFrame};
use serde_json::json;

use super::stream::Events;
use super::{ProjectReads, Registry, controller_not_found, native_json, session_not_started};
use crate::units::{
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
};

const THREAD_RESOURCE_SQL: &str = r#"SELECT "resourceId" FROM mastra_threads WHERE id = $1"#;

const RESOURCE_HAS_THREAD_SQL: &str =
    r#"SELECT 1 FROM mastra_threads WHERE "resourceId" = $1 LIMIT 1"#;

const DELETE_MESSAGES_SQL: &str = r#"DELETE FROM mastra_messages WHERE thread_id = $1"#;

const VECTOR_TABLES_SQL: &str = r#"SELECT tablename FROM pg_tables
        WHERE schemaname = $1
        AND (tablename = 'memory_messages' OR tablename LIKE 'memory_messages_%')"#;

const DELETE_THREAD_SQL: &str = r#"DELETE FROM mastra_threads WHERE id = $1"#;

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
    let integrations = integrations(storage);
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
    match owned_thread(&storage.pool, &thread_id, &resource).await {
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
    if let Err(error) = delete_thread(&storage.pool, &thread_id).await {
        return storage_error(error, headers);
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

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"][..]
    } else {
        &["github"][..]
    }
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

async fn owned_thread(
    pool: &sqlx::PgPool,
    thread_id: &str,
    resource: &str,
) -> Result<bool, sqlx::Error> {
    let bound = sqlx::query_scalar::<_, Option<String>>(THREAD_RESOURCE_SQL)
        .bind(thread_id)
        .fetch_optional(pool)
        .await?;
    Ok(bound.and_then(|resource| resource).as_deref() == Some(resource))
}

async fn delete_thread(pool: &sqlx::PgPool, thread_id: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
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
    sqlx::query(DELETE_THREAD_SQL)
        .bind(thread_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

fn publish_thread_deleted(events: &Events, cleared: bool, thread_id: &str) {
    let mut payloads = Vec::new();
    if cleared {
        let queued = json!({"type": "follow_up_queued", "count": 0});
        payloads.push(EventFrames::shared(SseFrame::new(format!(
            "data: {queued}\n\n"
        ))));
    }
    let deleted = json!({"type": "thread_deleted", "threadId": thread_id});
    payloads.push(EventFrames::shared(SseFrame::new(format!(
        "data: {deleted}\n\n"
    ))));
    if let Err(error) = events.publish_with(
        &None,
        |snapshot| {
            payloads
                .iter()
                .flat_map(|event| {
                    [
                        event.clone(),
                        EventFrames::with_views(snapshot.full(), None),
                    ]
                })
                .collect::<Vec<_>>()
        },
        Instant::now(),
    ) {
        tracing::debug!(%error, "controller thread delete event not delivered");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::factory_mastra_api_agent_controller::BODY_LIMIT;
    use axum::{
        body::{Body, to_bytes},
        http::{Method, Request},
    };
    use serde_json::Value;

    const PIN: &[u8] = include_bytes!("rust-controller-thread-delete-glm-original.json");

    fn rows() -> Vec<Value> {
        let pin: Value = serde_json::from_slice(PIN).expect("pin parses");
        pin["requests"].as_array().expect("requests").clone()
    }

    fn registry() -> Registry {
        let (_shutdown, receiver) = tokio::sync::watch::channel(false);
        Registry::new(receiver)
    }

    fn storage() -> ProjectReads {
        ProjectReads {
            pool: sqlx::PgPool::connect_lazy(
                "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
            )
            .expect("lazy pool"),
            split_window: crate::units::SplitWindow::default(),
            integrations: &[],
            session_repository_registered: false,
            version_control_configured: false,
            sessions: std::sync::Arc::new(dev::session_runtime::test_registry()),
            native_features: false,
            mcp_configuration: None,
            absent_integration_status: false,
            cold_session_integrations: None,
            cold_run_queue: false,
            sandbox_env_key: crate::units::SandboxEnvKey::from_config(
                "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            )
            .expect("synthetic key"),
            cold_model_catalog: false,
            catalog_state: crate::catalog_environment::CatalogState::Unavailable,
            provider_check_client: reqwest::Client::new(),
            gitlab: None,
            github_webhook_secret: String::new(),
            github_app: None,
            gitlab_webhook_secret: String::new(),
            local_factory_settings: false,
            integrations_readiness: crate::units::IntegrationReadiness::new(
                sqlx::PgPool::connect_lazy(
                    "postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity",
                )
                .expect("lazy pool"),
                crate::units::SandboxEnvKey::from_config(
                    "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
                )
                .expect("synthetic key"),
            ),
            run_slots: factory_dispatcher::slots::SlotsLedger::new(),
            dispatch_limits: mastra_contracts::factory_dispatch_policy::DispatchLimits::new(
                Some(8.0),
                Some(2.0),
            ),
        }
    }

    async fn replay_with(
        registry: &Registry,
        storage: &ProjectReads,
        controller_id: &str,
        session_id: &str,
        thread_id: &str,
    ) -> (u64, Value) {
        let request = Request::builder()
            .method(Method::DELETE)
            .uri(format!(
                "/api/agent-controller/{controller_id}/sessions/{session_id}/threads/{thread_id}"
            ))
            .body(Body::from("{}"))
            .expect("request builds");
        let (parts, _body) = request.into_parts();
        let response = handle(
            registry,
            storage,
            controller_id,
            session_id,
            thread_id,
            &parts.headers,
        )
        .await;
        let status = u64::from(response.status().as_u16());
        let bytes = to_bytes(response.into_body(), BODY_LIMIT)
            .await
            .expect("body reads");
        let value = serde_json::from_slice(&bytes).expect("json body");
        (status, value)
    }

    #[tokio::test]
    #[ignore = "needs the disposable lab started by replay-controller-thread-delete.sh"]
    async fn failures_match_the_pinned_thread_delete() {
        let rows = rows();
        let registry = registry();
        let storage = storage();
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
            let row = rows
                .iter()
                .find(|row| row["name"] == name)
                .expect("pinned case");
            let (status, value) =
                replay_with(&registry, &storage, controller_id, session_id, thread_id).await;
            assert_eq!(status, row["status"].as_u64().expect("status"), "{name}");
            assert_eq!(value, row["body"], "{name}");
        }
    }

    #[tokio::test]
    #[ignore = "needs the disposable lab started by replay-controller-thread-delete.sh"]
    async fn bound_and_unbound_match_the_pinned_thread_delete() {
        let rows = rows();
        let registry = registry();
        let storage = storage();
        let unbound = rows
            .iter()
            .find(|row| row["name"] == "delete_unbound")
            .expect("pinned case");
        let (status, value) =
            replay_with(&registry, &storage, "code", "td-glm-multi", "td-glm-extra").await;
        assert_eq!(
            status,
            unbound["status"].as_u64().expect("status"),
            "unbound"
        );
        assert_eq!(value, unbound["body"], "unbound");
        let events = registry
            .open_stream(&storage, "td-glm-multi")
            .await
            .expect("stream opens")
            .expect("stream created");
        assert_eq!(
            registry.thread_for("td-glm-multi").await.as_deref(),
            Some("td-glm-multi")
        );
        let bound = rows
            .iter()
            .find(|row| row["name"] == "delete_bound")
            .expect("pinned case");
        let (status, value) =
            replay_with(&registry, &storage, "code", "td-glm-multi", "td-glm-multi").await;
        assert_eq!(status, bound["status"].as_u64().expect("status"), "bound");
        assert_eq!(value, bound["body"], "bound");
        assert_eq!(registry.thread_for("td-glm-multi").await, None);
        assert!(registry.stream_for("td-glm-multi").await.is_some());
        drop(events);
    }
}
