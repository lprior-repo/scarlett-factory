use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::json;
use sqlx::PgPool;

use super::{
    ProjectReads, Registry, controller_not_found, malformed_json_body, native_json,
    session_not_started,
};
use crate::units::hono_decode_component;

const THREAD_RESOURCE_SQL: &str = r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1"#;

const SCOPED_THREAD_SQL: &str = r#"SELECT 1 FROM scarlett_threads WHERE "resourceId" = $1
    AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
    LIMIT 1"#;

pub(super) async fn interrupt_current_in(
    registry: &Registry,
    storage: &ProjectReads,
    session_id: &str,
    runtime: Option<&super::TurnRuntime>,
    scope: Option<&crate::units::parity::ProjectScope>,
) -> Result<(), Response> {
    let _transition = registry.transition_guard(session_id).await;
    match resumable(registry, &storage.pool, session_id).await {
        Ok(true) => {
            let target = {
                let mut sessions = registry.shard(session_id).lock().await;
                if let Err(error) =
                    super::lifecycle::resume_session_in(&mut sessions, storage, session_id, scope)
                        .await
                {
                    return Err(error.stream_response(&HeaderMap::new()));
                }
                sessions
                    .get(session_id)
                    .filter(|session| !session.thread.is_empty())
                    .map(|session| {
                        if let Some(runtime) = runtime {
                            runtime.abort_session_thread(session_id, &session.thread);
                        }
                        (session.thread.clone(), session.resource.clone())
                    })
            };
            if let Some((thread_id, resource)) = target {
                if let Err(error) =
                    super::pending::close(&storage.pool, session_id, &thread_id, None).await
                {
                    tracing::error!(%error, "controller durable abort failed");
                    return Err(native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"error aborting controller session"}),
                        &HeaderMap::new(),
                    ));
                }
                if let Some(events) = registry.stream_for(session_id).await {
                    super::stream::clear_wait(&events, &thread_id);
                }
                use crate::units::factory_scarlett_api_agent_subscribe as runs;
                let abort = match scope {
                    Some(scope) => {
                        runs::abort_thread_scoped(
                            runs::storage_instance_id(storage),
                            (scope.org_id(), scope.project_id()),
                            "code",
                            Some(&resource),
                            &thread_id,
                            None,
                            false,
                        )
                        .await
                    }
                    None => {
                        runs::abort_thread(
                            runs::storage_instance_id(storage),
                            "code",
                            Some(&resource),
                            &thread_id,
                            None,
                            false,
                        )
                        .await
                    }
                };
                if let Err(error) = abort
                {
                    tracing::error!(?error, "controller inbox abort failed");
                    return Err(native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"error aborting controller session"}),
                        &HeaderMap::new(),
                    ));
                }
            }
            Ok(())
        }
        Ok(false) => Err(native_json(
            StatusCode::NOT_FOUND,
            session_not_started(session_id),
            &HeaderMap::new(),
        )),
        Err(error) => {
            tracing::error!(%error, "controller abort storage failed");
            Err(native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "error aborting controller session"}),
                &HeaderMap::new(),
            ))
        }
    }
}

pub(super) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller_id: &str,
    session_id: &str,
    body: Body,
    headers: &HeaderMap,
    runtime: Option<&super::TurnRuntime>,
    scope: Option<&crate::units::parity::ProjectScope>,
) -> Response {
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    if let Some(response) = malformed_json_body(body, headers).await {
        return response;
    }
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let _transition = registry.transition_guard(&session_id).await;
    match resumable(registry, &storage.pool, &session_id).await {
        Ok(true) => {
            let target = {
                let mut sessions = registry.shard(&session_id).lock().await;
                if let Err(error) =
                    super::lifecycle::resume_session_in(&mut sessions, storage, &session_id, scope)
                        .await
                {
                    return error.stream_response(headers);
                }
                let session = sessions.get(&*session_id);
                if super::thread_header_mismatch(
                    headers,
                    session.map(|session| session.thread.as_str()),
                ) {
                    return super::thread_conflict(headers);
                }
                session
                    .filter(|session| !session.thread.is_empty())
                    .map(|session| {
                        if let Some(runtime) = runtime {
                            runtime.abort_session_thread(&session_id, &session.thread);
                        }
                        (session.thread.clone(), session.resource.clone())
                    })
            };
            if let Some((thread_id, resource)) = target {
                if let Err(error) =
                    super::pending::close(&storage.pool, &session_id, &thread_id, None).await
                {
                    tracing::error!(%error, "controller durable abort failed");
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"error aborting controller session"}),
                        headers,
                    );
                }
                if let Some(events) = registry.stream_for(&session_id).await {
                    super::stream::clear_wait(&events, &thread_id);
                }
                use crate::units::factory_scarlett_api_agent_subscribe as runs;
                let abort = match scope {
                    Some(scope) => {
                        runs::abort_thread_scoped(
                            runs::storage_instance_id(storage),
                            (scope.org_id(), scope.project_id()),
                            "code",
                            Some(&resource),
                            &thread_id,
                            None,
                            true,
                        )
                        .await
                    }
                    None => {
                        runs::abort_thread(
                            runs::storage_instance_id(storage),
                            "code",
                            Some(&resource),
                            &thread_id,
                            None,
                            true,
                        )
                        .await
                    }
                };
                if let Err(error) = abort
                {
                    tracing::error!(?error, "controller inbox abort failed");
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"error aborting controller session"}),
                        headers,
                    );
                }
            }
            native_json(StatusCode::OK, json!({"ok": true}), headers)
        }
        Ok(false) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(&session_id),
            headers,
        ),
        Err(error) => {
            tracing::error!(%error, "controller abort storage failed");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "error aborting controller session"}),
                headers,
            )
        }
    }
}

async fn resumable(
    registry: &Registry,
    pool: &PgPool,
    session_id: &str,
) -> Result<bool, sqlx::Error> {
    if registry.resource_for(session_id).await.is_some() {
        return Ok(true);
    }
    let bound = sqlx::query_scalar::<_, Option<String>>(THREAD_RESOURCE_SQL)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
    match bound {
        Some(resource) => Ok(resource.is_some()),
        None => Ok(sqlx::query_scalar::<_, i32>(SCOPED_THREAD_SQL)
            .bind(session_id)
            .fetch_optional(pool)
            .await?
            .is_some()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{registry, storage_at};
    use super::*;
    use serde_json::Value;

    #[tokio::test]
    async fn abort_cancels_live_turn_for_resumable_session() {
        use scarlett_runtime::turn::controller_turn::ApprovalDecision;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let tools = replay_db_rs::ToolPaths::from_path().expect("PostgreSQL tools available");
        let db = replay_db_rs::ReplayDb::start(tools)
            .await
            .expect("test database started");
        let storage = storage_at(&db.url());
        let mut conn = storage
            .pool
            .acquire()
            .await
            .expect("test database connected");
        crate::fresh_schema::ensure_public_schema(&mut conn)
            .await
            .expect("test schema installed");
        drop(conn);
        let session_id = format!("controller-abort-{}", uuid::Uuid::new_v4());
        let registry = registry();
        let thread_id = session_id.clone();
        super::super::lifecycle::ensure_thread(&storage.pool, &session_id, "local", "")
            .await
            .expect("session thread created");
        let live_session = super::super::lifecycle::Session {
            resource: "local".to_owned(),
            thread: thread_id.clone(),
            tags: serde_json::Map::new(),
            stream: None,
            hub: Arc::new(scarlett_runtime::turn::approval_park::ApprovalHub::default()),
        };
        registry
            .shard(&session_id)
            .lock()
            .await
            .insert(session_id.clone(), live_session);
        let live_runs =
            Arc::new(scarlett_runtime::live_sessions::live_runs::LiveRunRegistry::default());
        let runtime = super::super::TurnRuntime::from_env(
            storage.pool.clone(),
            Arc::clone(&live_runs),
            None,
            None,
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let hub = Arc::new(scarlett_runtime::turn::approval_park::ApprovalHub::default());
        let call_id = "controller-abort-approval";
        let run_id = "controller-abort-run";
        hub.with_state(|state| state.arm(call_id, "shell", &thread_id, run_id, &Value::Null))
            .expect("approval gate armed");
        let registration = runtime.register_cancellation(
            session_id.clone(),
            Arc::clone(&cancel),
            Arc::clone(&hub),
            thread_id.clone(),
            run_id.to_owned(),
        );
        let sibling_cancel = Arc::new(AtomicBool::new(false));
        let _sibling = runtime.register_cancellation(
            session_id.clone(),
            Arc::clone(&sibling_cancel),
            Arc::new(scarlett_runtime::turn::approval_park::ApprovalHub::default()),
            "controller-abort-sibling-thread".to_owned(),
            "controller-abort-sibling-run".to_owned(),
        );
        let response = handle(
            &registry,
            &storage,
            "code",
            &session_id,
            Body::from("{}"),
            &HeaderMap::new(),
            Some(&runtime),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(cancel.load(Ordering::Relaxed));
        assert!(
            hub.with_state(|state| matches!(
                state.decision_for(call_id, &thread_id, run_id),
                Some(ApprovalDecision::Denied { .. })
            ))
            .expect("approval decision readable")
        );
        assert!(!sibling_cancel.load(Ordering::Relaxed));
        drop(registration);
        let response = handle(
            &registry,
            &storage,
            "code",
            &session_id,
            Body::from("{}"),
            &HeaderMap::new(),
            Some(&runtime),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!sibling_cancel.load(Ordering::Relaxed));
        assert!(!runtime.abort_session_thread(&session_id, "missing-controller-abort-thread"));
    }
}
