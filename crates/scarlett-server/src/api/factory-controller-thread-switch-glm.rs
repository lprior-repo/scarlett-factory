use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::lifecycle::{BindOutcome, CreateError};
use super::{
    ProjectReads, Registry, controller_not_found, native_json, session_not_started, stream,
};
use crate::units::{
    factory_session_reads::{ProjectScope, guarded_session_resource_for_request},
    hono_decode_component,
};

const SCOPED_THREAD_SQL: &str = r#"SELECT 1 FROM scarlett_threads WHERE "resourceId" = $1
    AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
    LIMIT 1"#;

pub(in crate::units) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
    scope: Option<&ProjectScope>,
) -> Response {
    let thread_id = body
        .and_then(|value| value.get("threadId"))
        .and_then(Value::as_str);
    let Some(thread_id) = thread_id else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"threadId","message":"Invalid input: expected string, received undefined"}]}),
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
    let _transition = registry.transition_guard(&session_id).await;
    match session_started(registry, &storage.pool, &session_id, scope).await {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(_) => return storage_failure(headers),
    }
    let live_resource = registry.resource_for(&session_id).await;
    let authorized_resource = match guarded_session_resource_for_request(
        &storage.pool,
        &session_id,
        storage.integrations,
        live_resource.as_deref(),
        scope,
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
    if headers.contains_key(super::THREAD_HEADER) {
        let mut sessions = registry.shard(&session_id).lock().await;
        if !sessions.contains_key(&*session_id) {
            match super::lifecycle::resume_session_in(&mut sessions, storage, &session_id, scope)
                .await
            {
                Ok(Some(_)) => {}
                Ok(None) | Err(CreateError::Denied | CreateError::Policy(_)) => {
                    return native_json(
                        StatusCode::NOT_FOUND,
                        session_not_started(&session_id),
                        headers,
                    );
                }
                Err(_) => return storage_failure(headers),
            }
        }
        if super::thread_header_mismatch(
            headers,
            sessions.get(&*session_id).map(|s| s.thread.as_str()),
        ) {
            return super::thread_conflict(headers);
        }
    }
    let mut target_guard = match storage.pool.begin().await {
        Ok(transaction) => transaction,
        Err(_) => return storage_failure(headers),
    };
    let prepared = match registry
        .prepare_thread_binding_in(
            storage,
            &session_id,
            &authorized_resource,
            thread_id,
            &mut target_guard,
            scope,
        )
        .await
    {
        Ok(prepared) => prepared,
        Err(CreateError::Denied) | Err(CreateError::ForeignThread(_)) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Thread not found: {thread_id}")}),
                headers,
            );
        }
        Err(CreateError::Database(_)) => return storage_failure(headers),
        Err(_) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
    };
    let thread_id = thread_id.to_owned();
    let committed = prepared
        .commit_with(&storage.pool, target_guard, move |outcome| {
            if let BindOutcome::Switched {
                previous,
                events: Some(events),
                ..
            } = outcome
            {
                stream::publish_model_events(
                    &events,
                    [json!({
                        "type":"thread_changed",
                        "threadId":thread_id,
                        "previousThreadId":previous
                    })],
                );
            }
        })
        .await;
    if committed.is_err() {
        return storage_failure(headers);
    }
    native_json(StatusCode::OK, acknowledgement(), headers)
}

async fn session_started(
    registry: &Registry,
    pool: &PgPool,
    session_id: &str,
    scope: Option<&ProjectScope>,
) -> Result<bool, sqlx::Error> {
    if registry.resource_for(session_id).await.is_some() {
        return Ok(true);
    }
    let Some(scope) = scope else {
        let bound = super::thread_owner::stored_thread_resource(pool, session_id).await?;
        return match bound {
            Some(resource) => Ok(resource.is_some()),
            None => Ok(sqlx::query_scalar::<_, i32>(SCOPED_THREAD_SQL)
                .bind(session_id)
                .fetch_optional(pool)
                .await?
                .is_some()),
        };
    };
    let predicate = super::lifecycle::thread_scope_predicate("$2", "$3");
    let bound_sql = format!(
        "SELECT t.\"resourceId\" FROM scarlett_threads t \
         WHERE t.id = $1 AND {predicate}"
    );
    let bound = sqlx::query_scalar::<_, Option<String>>(&bound_sql)
        .bind(session_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(pool)
        .await?;
    match bound {
        Some(resource) => Ok(resource.is_some()),
        None => {
            let sql = format!(
                "SELECT 1 FROM scarlett_threads t WHERE t.\"resourceId\" = $1 \
                 AND NOT COALESCE(t.metadata @> '{{\"forkedSubagent\":true}}'::jsonb, false) \
                 AND {predicate} LIMIT 1"
            );
            Ok(sqlx::query_scalar::<_, i32>(&sql)
                .bind(session_id)
                .bind(scope.org_id())
                .bind(scope.project_id())
                .fetch_optional(pool)
                .await?
                .is_some())
        }
    }
}

fn acknowledgement() -> Value {
    json!({"ok":true})
}

fn storage_failure(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error switching controller thread"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use std::{
        task::{Context, Poll, Waker},
        time::Instant,
    };

    use super::super::test_support::{registry, storage};
    use super::*;
    use axum::{body::to_bytes, http::header::CONTENT_TYPE};
    use scarlett_runtime::stream::session_sse::{SessionSseSubscription, SseView};
    use serde_json::Value;
    use sqlx::PgPool;

    fn json_headers() -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, "application/json".parse().expect("header"));
        headers
    }

    fn messages(subscription: &mut SessionSseSubscription) -> Vec<Value> {
        let mut context = Context::from_waker(Waker::noop());
        let mut messages = Vec::new();
        while let Poll::Ready(Some(frame)) = subscription.poll_frame(Instant::now(), &mut context) {
            if let Some(data) = frame.as_str().strip_prefix("data: ")
                && let Ok(message) = serde_json::from_str::<Value>(data)
            {
                messages.push(message);
            }
        }
        messages
    }

    async fn seed_thread(pool: &PgPool, id: &str, resource: &str, session: Option<&str>) {
        let metadata =
            session.map_or_else(|| json!({}), |session| json!({"factorySessionId":session}));
        sqlx::query(
            r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","updatedAt")
               VALUES ($1,$2,'synthetic switch',$3,now(),now())
               ON CONFLICT (id) DO UPDATE SET "resourceId"=EXCLUDED."resourceId", metadata=EXCLUDED.metadata"#,
        )
        .bind(id)
        .bind(resource)
        .bind(metadata)
        .execute(pool)
        .await
        .expect("seed thread");
    }

    async fn persisted_state(pool: &PgPool, session: &str, target: &str) -> Value {
        sqlx::query_scalar(
            r#"SELECT jsonb_build_object(
                'threads', COALESCE((SELECT jsonb_agg(to_jsonb(t) ORDER BY t.id)
                    FROM scarlett_threads t WHERE t.id = ANY($1)), '[]'::jsonb),
                'messages', COALESCE((SELECT jsonb_agg(to_jsonb(m) ORDER BY m.id)
                    FROM scarlett_messages m WHERE m.thread_id = ANY($1)), '[]'::jsonb))"#,
        )
        .bind(vec![session.to_owned(), target.to_owned()])
        .fetch_one(pool)
        .await
        .expect("read persisted switch state")
    }
    fn assert_disposable_database() {
        super::super::test_support::assert_disposable_database_url(
            "postgres://factory@127.0.0.1:54339/scarlett_test",
        );
    }

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL oracle"]
    async fn switch_recovered_binding_replaces_thread_and_publishes_sse_event() {
        assert_disposable_database();
        let storage = storage();
        super::super::test_support::ensure_schema().await;
        seed_thread(
            &storage.pool,
            "thread-switch-recovered-old",
            "local",
            Some("thread-switch-recovered-old"),
        )
        .await;
        seed_thread(&storage.pool, "thread-switch-recovered-next", "local", None).await;
        seed_thread(
            &storage.pool,
            "thread-switch-recovered-next-foreign-session",
            "local",
            Some("another-session"),
        )
        .await;
        let registry = registry();
        let events = registry
            .open_stream(&storage, "thread-switch-recovered-old")
            .await
            .expect("recover session stream")
            .expect("recovered session has an event stream");
        let mut subscription = events
            .subscribe(SseView::Full, Instant::now())
            .expect("subscribe before switching");
        messages(&mut subscription);
        assert!(matches!(
            subscription.poll_frame(Instant::now(), &mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
        let switched = handle(
            &registry,
            &storage,
            "code",
            "thread-switch-recovered-old",
            Some(&json!({"threadId":"thread-switch-recovered-next"})),
            &json_headers(),
            None,
        )
        .await;
        assert_eq!(switched.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(switched.into_body(), 1024).await.unwrap().as_ref(),
            br#"{"ok":true}"#
        );
        assert_eq!(
            registry
                .thread_for("thread-switch-recovered-old")
                .await
                .as_deref(),
            Some("thread-switch-recovered-next")
        );
        assert!(messages(&mut subscription).contains(&json!({
            "type":"thread_changed",
            "threadId":"thread-switch-recovered-next",
            "previousThreadId":"thread-switch-recovered-old"
        })));
        assert!(matches!(
            subscription.poll_frame(Instant::now(), &mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
        let invalid_same_thread = handle(
            &registry,
            &storage,
            "code",
            "thread-switch-recovered-old",
            Some(&json!({"threadId":"thread-switch-recovered-next-foreign-session"})),
            &json_headers(),
            None,
        )
        .await;
        assert_eq!(invalid_same_thread.status(), StatusCode::NOT_FOUND);
        let same_thread = handle(
            &registry,
            &storage,
            "code",
            "thread-switch-recovered-old",
            Some(&json!({"threadId":"thread-switch-recovered-next"})),
            &json_headers(),
            None,
        )
        .await;
        assert_eq!(same_thread.status(), StatusCode::OK);
        assert!(!messages(&mut subscription).iter().any(|message| {
            message["type"] == "thread_changed"
                && message["threadId"] == "thread-switch-recovered-next"
                && message["previousThreadId"] == "thread-switch-recovered-next"
        }));
        let switched_back = handle(
            &registry,
            &storage,
            "code",
            "thread-switch-recovered-old",
            Some(&json!({"threadId":"thread-switch-recovered-old"})),
            &json_headers(),
            None,
        )
        .await;
        assert_eq!(switched_back.status(), StatusCode::OK);
        assert!(messages(&mut subscription).contains(&json!({
            "type":"thread_changed",
            "threadId":"thread-switch-recovered-old",
            "previousThreadId":"thread-switch-recovered-next"
        })));
        assert!(matches!(
            subscription.poll_frame(Instant::now(), &mut Context::from_waker(Waker::noop())),
            Poll::Pending
        ));
    }

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL oracle"]
    async fn handler_switch_keeps_live_binding_ephemeral_across_restart() {
        assert_disposable_database();
        let storage = storage();
        super::super::test_support::ensure_schema().await;
        let session = "thread-switch-handler-recovery-session";
        let target = "thread-switch-handler-recovery-target";
        seed_thread(&storage.pool, session, "local", Some(session)).await;
        seed_thread(&storage.pool, target, "local", None).await;
        sqlx::query(
            r#"UPDATE scarlett_threads SET metadata = '{"tokenUsage":{"totalTokens":13}}' WHERE id = $1"#,
        )
        .bind(target)
        .execute(&storage.pool)
        .await
        .expect("seed target stream usage");
        sqlx::query(
            r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
               VALUES ($1, $2, $3, 'user', 'text', now() AT TIME ZONE 'UTC', now(), 'local')"#,
        )
        .bind("thread-switch-handler-recovery-old-message")
        .bind(session)
        .bind(r#"{"format":2,"parts":[{"type":"text","text":"Old thread transcript"}]}"#)
        .execute(&storage.pool)
        .await
        .expect("seed old thread message");
        sqlx::query(
            r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
               VALUES ($1, $2, $3, 'assistant', 'text', now() AT TIME ZONE 'UTC', now(), 'local')"#,
        )
        .bind("thread-switch-handler-recovery-target-message")
        .bind(target)
        .bind(r#"{"format":2,"parts":[{"type":"text","text":"Target thread transcript"}]}"#)
        .execute(&storage.pool)
        .await
        .expect("seed target thread message");
        let persisted_before = persisted_state(&storage.pool, session, target).await;
        let live_registry = registry();
        assert!(live_registry.thread_for(session).await.is_none());
        assert!(live_registry.stream_for(session).await.is_none());

        let response = handle(
            &live_registry,
            &storage,
            "code",
            session,
            Some(&json!({"threadId":target})),
            &json_headers(),
            None,
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            live_registry.thread_for(session).await.as_deref(),
            Some(target)
        );
        assert!(live_registry.stream_for(session).await.is_none());
        let persisted_after_switch = persisted_state(&storage.pool, session, target).await;
        assert_eq!(persisted_after_switch, persisted_before);
        let events = live_registry
            .open_stream(&storage, session)
            .await
            .expect("open stream on switched session")
            .expect("switched session stream exists");
        assert!(live_registry.stream_for(session).await.is_some());
        let mut subscription = events
            .subscribe(SseView::Lean, Instant::now())
            .expect("subscribe to switched session");
        assert!(messages(&mut subscription).iter().any(|message| {
            message["type"] == "usage_update" && message["total"]["totalTokens"] == 13
        }));
        let unrelated_latest = "thread-switch-handler-recovery-unrelated-latest";
        seed_thread(&storage.pool, unrelated_latest, "local", None).await;
        sqlx::query(
            r#"UPDATE scarlett_threads SET "updatedAt" = now() + interval '1 minute',
                "updatedAtZ" = clock_timestamp() + interval '1 minute' WHERE id = $1"#,
        )
        .bind(unrelated_latest)
        .execute(&storage.pool)
        .await
        .expect("make an unbound thread newer than the switched session thread");

        let restarted_registry = registry();
        let resumed = restarted_registry
            .resume(&storage, session)
            .await
            .expect("resume switched session")
            .expect("switched session remains resumable");
        assert_eq!(resumed.1, session);
        assert_ne!(resumed.1, target);
        assert_ne!(resumed.1, unrelated_latest);
        assert_eq!(
            persisted_state(&storage.pool, session, target).await,
            persisted_before
        );
    }

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL oracle"]
    async fn missing_target_thread_is_not_a_successful_switch() {
        assert_disposable_database();
        let storage = storage();
        super::super::test_support::ensure_schema().await;
        let session = "thread-switch-empty-target-session";
        let target = "thread-switch-empty-target";
        seed_thread(&storage.pool, session, "local", Some(session)).await;
        let registry = registry();
        let resumed = registry
            .resume(&storage, session)
            .await
            .expect("recover current binding")
            .expect("session is resumable");
        assert_eq!(resumed.1, session);
        assert!(registry.stream_for(session).await.is_none());
        let response = handle(
            &registry,
            &storage,
            "code",
            session,
            Some(&json!({"threadId":target})),
            &json_headers(),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(registry.thread_for(session).await.as_deref(), Some(session));
        assert!(registry.stream_for(session).await.is_none());
    }

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL oracle"]
    async fn missing_live_binding_is_not_a_successful_switch() {
        assert_disposable_database();
        let storage = storage();
        super::super::test_support::ensure_schema().await;
        let session = "thread-switch-unbound-session";
        let target = "thread-switch-unbound-target";
        seed_thread(&storage.pool, target, session, Some("another-session")).await;
        seed_thread(
            &storage.pool,
            "thread-switch-unbound-foreign-session",
            "other-resource",
            None,
        )
        .await;
        let registry = registry();
        let response = handle(
            &registry,
            &storage,
            "code",
            session,
            Some(&json!({"threadId":target})),
            &json_headers(),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(registry.thread_for(session).await.is_none());
        assert!(registry.stream_for(session).await.is_none());
        let foreign_response = handle(
            &registry,
            &storage,
            "code",
            session,
            Some(&json!({"threadId":"thread-switch-unbound-foreign-session"})),
            &json_headers(),
            None,
        )
        .await;
        assert_eq!(foreign_response.status(), StatusCode::NOT_FOUND);
        let target_binding: Option<String> = sqlx::query_scalar(
            "SELECT metadata->>'factorySessionId' FROM scarlett_threads WHERE id=$1",
        )
        .bind(target)
        .fetch_one(&storage.pool)
        .await
        .expect("read unchanged target binding");
        assert_eq!(target_binding.as_deref(), Some("another-session"));
    }

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL oracle"]
    async fn recovered_binding_rejects_a_missing_target_thread() {
        assert_disposable_database();
        let storage = storage();
        super::super::test_support::ensure_schema().await;
        let session = "thread-switch-stale-target-session";
        let target = "thread-switch-stale-target";
        seed_thread(&storage.pool, session, "local", Some(session)).await;
        seed_thread(&storage.pool, target, "local", None).await;
        let registry = registry();
        registry
            .open_stream(&storage, session)
            .await
            .expect("recover current binding")
            .expect("session stream exists");
        sqlx::query("DELETE FROM scarlett_threads WHERE id = $1")
            .bind(target)
            .execute(&storage.pool)
            .await
            .expect("remove target after recovering current binding");
        let response = handle(
            &registry,
            &storage,
            "code",
            session,
            Some(&json!({"threadId":target})),
            &json_headers(),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(registry.thread_for(session).await.as_deref(), Some(session));
        assert!(registry.stream_for(session).await.is_some());
    }

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL oracle"]
    async fn restarted_binding_matches_persisted_state_and_messages() {
        assert_disposable_database();
        let storage = storage();
        super::super::test_support::ensure_schema().await;
        let session = "thread-switch-restart-stable-session";
        let target = "thread-switch-restart-stable-target";
        seed_thread(&storage.pool, session, "local", Some(session)).await;
        seed_thread(&storage.pool, target, "local", None).await;
        sqlx::query(
            r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
               VALUES ('thread-switch-restart-message', $1, $2, 'user', 'text', now() AT TIME ZONE 'UTC', now(), 'local')"#,
        )
        .bind(target)
        .bind(r#"{"format":2,"parts":[{"type":"text","text":"Durable target transcript"}]}"#)
        .execute(&storage.pool)
        .await
        .expect("seed target transcript");
        let persisted_before = persisted_state(&storage.pool, session, target).await;

        let live_registry = registry();
        live_registry
            .open_stream(&storage, session)
            .await
            .expect("recover current binding")
            .expect("session stream exists");
        assert_eq!(
            live_registry.thread_for(session).await.as_deref(),
            Some(session)
        );
        let switched = handle(
            &live_registry,
            &storage,
            "code",
            session,
            Some(&json!({"threadId":target})),
            &json_headers(),
            None,
        )
        .await;
        assert_eq!(switched.status(), StatusCode::OK);
        assert_eq!(
            live_registry.thread_for(session).await.as_deref(),
            Some(target)
        );
        assert_eq!(
            persisted_state(&storage.pool, session, target).await,
            persisted_before
        );

        let restarted_registry = registry();
        let resumed = restarted_registry
            .resume(&storage, session)
            .await
            .expect("resume after restart")
            .expect("persisted session remains resumable");
        assert_eq!(resumed.1, session);
        assert_eq!(
            persisted_state(&storage.pool, session, target).await,
            persisted_before
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM scarlett_messages WHERE thread_id=$1"
            )
            .bind(target)
            .fetch_one(&storage.pool)
            .await
            .expect("count target transcript after restart"),
            1
        );
    }

    #[tokio::test]
    #[ignore = "requires the disposable PostgreSQL oracle"]
    async fn recovered_same_thread_request_revalidates_binding() {
        assert_disposable_database();
        let storage = storage();
        super::super::test_support::ensure_schema().await;
        let session = "thread-switch-stale-binding-session";
        seed_thread(&storage.pool, session, "local", Some(session)).await;
        let registry = registry();
        registry
            .open_stream(&storage, session)
            .await
            .expect("recover current binding")
            .expect("session stream exists");
        assert_eq!(registry.thread_for(session).await.as_deref(), Some(session));
        assert_eq!(
            sqlx::query(
                "UPDATE scarlett_threads SET metadata = jsonb_set(metadata, '{factorySessionId}', to_jsonb('other-session'::text)) WHERE id = $1",
            )
            .bind(session)
            .execute(&storage.pool)
            .await
            .expect("invalidate recovered binding")
            .rows_affected(),
            1
        );
        let response = handle(
            &registry,
            &storage,
            "code",
            session,
            Some(&json!({"threadId":session})),
            &json_headers(),
            None,
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(registry.thread_for(session).await.as_deref(), Some(session));
    }
}
