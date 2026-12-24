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

const DELETE_THREAD_STATE_SQL: &str = r#"DELETE FROM scarlett_thread_state WHERE "threadId" = $1"#;

const VECTOR_TABLES_SQL: &str = r#"SELECT tablename FROM pg_tables
        WHERE schemaname = $1
        AND (tablename = 'memory_messages' OR tablename LIKE 'memory_messages_%')"#;

const BEGIN_READ_COMMITTED: &str = "BEGIN ISOLATION LEVEL READ COMMITTED";

const DELETE_OWNED_THREAD_SQL: &str =
    r#"DELETE FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2"#;

pub(super) async fn handle(
    registry: &std::sync::Arc<Registry>,
    storage: &ProjectReads,
    controller_id: &str,
    session_id: &str,
    thread_id: &str,
    headers: &HeaderMap,
    (live_runs, runtime): (
        &std::sync::Arc<scarlett_runtime::live_sessions::live_runs::LiveRunRegistry>,
        Option<&super::TurnRuntime>,
    ),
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
    let _transition = registry.transition_guard(&session_id).await;
    let integrations = storage.integrations;
    let live_resource = registry.resource_for(&session_id).await;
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
    use crate::units::factory_scarlett_api_agent_subscribe as runs;
    let (deletion, live_thread) = {
        let mut sessions = registry.shard(&session_id).lock().await;
        if headers.contains_key(super::THREAD_HEADER)
            && let Err(error) =
                super::lifecycle::resume_session(&mut sessions, storage, &session_id).await
        {
            return match error {
                super::lifecycle::CreateError::Denied
                | super::lifecycle::CreateError::Policy(_) => session_not_found(headers),
                error => storage_error(error, headers),
            };
        }
        let live_thread = sessions
            .get(&*session_id)
            .map(|session| session.thread.as_str());
        if super::thread_header_mismatch(headers, live_thread)
            || super::thread_header_mismatch(headers, Some(&thread_id))
        {
            return super::thread_conflict(headers);
        }
        match target_exists(&storage.pool, &thread_id, &resource).await {
            Ok(true) => {}
            Ok(false) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"Thread not found"}),
                    headers,
                );
            }
            Err(error) => return storage_error(error, headers),
        }
        let Some(deletion) = runs::ThreadDeleteGuard::acquire(storage, &resource, &thread_id)
        else {
            return storage_error("thread deletion already in progress", headers);
        };
        if let Some(runtime) = runtime {
            runtime.abort_thread_for_delete(&thread_id);
        }
        (deletion, live_thread.map(str::to_owned))
    };
    let stop = async {
        runs::abort_thread(
            runs::storage_instance_id(storage),
            "code",
            Some(&resource),
            &thread_id,
            None,
            true,
        )
        .await?;
        deletion.wait_for_release().await;
        live_runs.wait_for_quiescent(&thread_id).await;
        Ok::<_, runs::ThreadRunError>(())
    };
    match tokio::time::timeout(std::time::Duration::from_secs(10), stop).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return storage_error(format_args!("{error:?}"), headers),
        Err(error) => return storage_error(error, headers),
    }
    let tx = match stage_delete(&storage.pool, &thread_id, &resource).await {
        Ok(Some(tx)) => tx,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": "Thread not found"}),
                headers,
            );
        }
        Err(error) => return storage_error(error, headers),
    };
    let registry = std::sync::Arc::clone(registry);
    let live_runs = std::sync::Arc::clone(live_runs);
    let session_id = session_id.into_owned();
    let thread_id = thread_id.into_owned();
    let committed = tokio::spawn(async move {
        let (_transition, _deletion) = (_transition, deletion);
        tx.commit().await?;
        #[cfg(test)]
        if let Some((committed, release)) = registry.delete_commit_gate.lock().await.take() {
            let _ = committed.send(());
            let _ = release.await;
        }
        live_runs.finish_thread(&thread_id);
        let cleared = live_thread.as_deref() == Some(thread_id.as_str());
        if cleared {
            registry.clear_thread_binding(&session_id, &thread_id).await;
        }
        if let Some(events) = registry.stream_for(&session_id).await {
            publish_thread_deleted(&events, cleared, &thread_id);
        }
        Ok::<_, sqlx::Error>(())
    })
    .await;
    match committed {
        Ok(Ok(())) => native_json(StatusCode::OK, json!({"ok": true}), headers),
        Ok(Err(error)) => storage_error(error, headers),
        Err(error) => storage_error(error, headers),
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

async fn target_exists(
    pool: &sqlx::PgPool,
    thread: &str,
    resource: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2)"#,
    )
    .bind(thread)
    .bind(resource)
    .fetch_one(pool)
    .await
}

async fn stage_delete(
    pool: &sqlx::PgPool,
    thread_id: &str,
    resource: &str,
) -> Result<Option<sqlx::Transaction<'static, sqlx::Postgres>>, sqlx::Error> {
    let mut tx = pool.begin_with(BEGIN_READ_COMMITTED).await?;
    let deleted = sqlx::query(DELETE_OWNED_THREAD_SQL)
        .bind(thread_id)
        .bind(resource)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if deleted == 0 {
        tx.rollback().await?;
        return Ok(None);
    }
    sqlx::query(DELETE_MESSAGES_SQL)
        .bind(thread_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(DELETE_THREAD_STATE_SQL)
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
    Ok(Some(tx))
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
}
