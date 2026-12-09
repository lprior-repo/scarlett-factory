use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    Original, ProjectReads, Registry, controller_not_found, lifecycle::REMOVED_SCOPE, native_json,
    original, plain_loopback_request, session_not_started,
};
use crate::units::{
    factory_session_model_policy as model_context,
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
    hono_query_pairs,
};

const LOCAL: &str = "local";
const GOAL_STATE_TYPE: &str = "goal";

enum Outcome {
    Goal(Value),
    Absent,
    NotStarted,
    Unavailable(String),
}

pub(super) async fn handle(
    original_state: Original,
    registry: &Registry,
    storage: &ProjectReads,
    controller_id: &str,
    session_id: &str,
    request: Request,
) -> Response {
    if !matches!(original_state, Original::Disabled) {
        return original::proxy(State(original_state), request).await;
    }
    let authorized = plain_loopback_request(&request);
    let query_scope_removed = hono_query_pairs(&request)
        .iter()
        .any(|(key, _)| key == "sessionScope");
    let (parts, _) = request.into_parts();
    let headers = &parts.headers;
    if !authorized {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    }
    if query_scope_removed {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error":"Invalid query parameters",
                "issues":[{"field":"sessionScope","message":REMOVED_SCOPE}]
            }),
            headers,
        );
    }
    let controller_id = hono_decode_component(controller_id);
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let integrations = if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"][..]
    } else {
        &["github"][..]
    };
    let live = registry.session(&session_id).await;
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        integrations,
        live.as_ref().map(|session| session.resource.as_str()),
    )
    .await
    {
        Ok(Some(resource)) => resource,
        Ok(None) => return denied(headers),
        Err(error) => return storage_failure(error, headers),
    };
    let thread = match live {
        Some(session) => Some(session.thread),
        None => match stored_thread(&storage.pool, &session_id, &resource).await {
            Ok(thread) => thread,
            Err(error) => return storage_failure(error, headers),
        },
    };
    match resolve(&storage.pool, integrations, &session_id, &resource, thread).await {
        Ok(Outcome::Goal(goal)) => native_json(StatusCode::OK, json!({"goal":goal}), headers),
        Ok(Outcome::Absent) => native_json(StatusCode::OK, json!({}), headers),
        Ok(Outcome::NotStarted) => not_started(&session_id, headers),
        Ok(Outcome::Unavailable(message)) => unavailable(message, headers),
        Err(error) => storage_failure(error, headers),
    }
}

async fn stored_thread(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT CASE WHEN "resourceId" = $2 THEN id END FROM mastra_threads WHERE id = $1"#,
    )
    .bind(session_id)
    .bind(resource)
    .fetch_optional(pool)
    .await
    .map(|thread| thread.flatten())
}

async fn resolve(
    pool: &PgPool,
    integrations: &[&str],
    session_id: &str,
    resource: &str,
    thread: Option<String>,
) -> Result<Outcome, sqlx::Error> {
    let thread = match thread {
        Some(thread) => thread,
        None if resource == session_id => match latest_thread(pool, resource).await? {
            Some(thread) => thread,
            None => return Ok(Outcome::NotStarted),
        },
        None => return Ok(Outcome::NotStarted),
    };
    let authority = model_context::check_authority(
        pool,
        LOCAL,
        model_context::Address {
            session: session_id,
            resource,
            thread: &thread,
        },
        integrations,
    )
    .await?;
    if let Err(denial) = authority {
        return Ok(Outcome::Unavailable(denial.to_string()));
    }
    Ok(match read(pool, &thread, resource).await? {
        Some(goal) => Outcome::Goal(goal),
        None => Outcome::Absent,
    })
}

async fn latest_thread(pool: &PgPool, resource: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(
        r#"SELECT id FROM mastra_threads WHERE "resourceId" = $1
            AND NOT COALESCE(metadata @> '{"forkedSubagent":true}'::jsonb, false)
            ORDER BY COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC') DESC, id DESC LIMIT 1"#,
    )
    .bind(resource)
    .fetch_optional(pool)
    .await
}

async fn read(pool: &PgPool, thread: &str, resource: &str) -> Result<Option<Value>, sqlx::Error> {
    let value = sqlx::query_scalar::<_, Option<Value>>(
        r#"SELECT value FROM mastra_thread_state
            WHERE "threadId" = $1 AND type = $2
                AND EXISTS (SELECT 1 FROM mastra_threads WHERE id = $1 AND "resourceId" = $3)"#,
    )
    .bind(thread)
    .bind(GOAL_STATE_TYPE)
    .bind(resource)
    .fetch_optional(pool)
    .await?
    .flatten();
    Ok(value.filter(|value| !value.is_null()))
}

fn denied(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Session not found"}),
        headers,
    )
}

fn not_started(session_id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        session_not_started(session_id),
        headers,
    )
}

fn unavailable(message: String, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":message}),
        headers,
    )
}

fn storage_failure(error: sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller goal storage failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading controller goal"}),
        headers,
    )
}
