use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    ProjectReads, Registry, controller_not_found, native_json, plain_loopback_request,
    session_not_started,
};
use crate::units::{factory_session_reads::ProjectScope, hono_decode_component, hono_query_pairs};

const REMOVED_SCOPE: &str = "sessionScope was removed; address the session by sessionId";
pub(super) const GOAL_STATE_TYPE: &str = "goal";

const OWN_THREAD_SQL: &str = "SELECT id FROM scarlett_threads WHERE id = $1";
const GOAL_SQL: &str =
    "SELECT value FROM scarlett_thread_state WHERE \"threadId\" = $1 AND \"type\" = $2";

#[path = "factory-controller-goal-view-glm-mutations.rs"]
mod mutations;

pub(super) use mutations::handle as handle_mutation;
pub(in crate::units) use mutations::{
    delete_goal, set_agent_goal, set_goal, update_agent_goal, update_goal,
    validation_error as validate_goal_body,
};
pub(super) async fn handle(
    storage: ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    request: Request,
    scope: Option<&ProjectScope>,
) -> Response {
    let headers = request.headers();
    if !plain_loopback_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            headers,
        );
    }
    let controller_id = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    if removed_scope(&request) {
        return removed_scope_response(headers);
    }
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let live_thread = registry.thread_for(&session_id).await;
    let thread =
        match resolve_thread(&storage.pool, &session_id, live_thread.as_deref(), scope).await {
            Ok(Some(thread)) => thread,
            Ok(None) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    session_not_started(&session_id),
                    headers,
                );
            }
            Err(error) => return storage_error(error, headers),
        };
    match read_goal(&storage.pool, &thread, scope).await {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(error) => storage_error(error, headers),
    }
}

async fn resolve_thread(
    pool: &PgPool,
    session_id: &str,
    live_thread: Option<&str>,
    scope: Option<&ProjectScope>,
) -> Result<Option<String>, sqlx::Error> {
    let Some(scope) = scope else {
        if let Some(thread) = live_thread {
            return Ok(Some(thread.to_owned()));
        }
        return sqlx::query_scalar::<_, String>(OWN_THREAD_SQL)
            .bind(session_id)
            .fetch_optional(pool)
            .await;
    };
    let predicate = super::lifecycle::thread_scope_predicate("$2", "$3");
    if let Some(thread) = live_thread {
        let sql = format!("SELECT t.id FROM scarlett_threads t WHERE t.id = $1 AND {predicate}");
        return sqlx::query_scalar::<_, String>(&sql)
            .bind(thread)
            .bind(scope.org_id())
            .bind(scope.project_id())
            .fetch_optional(pool)
            .await;
    }
    let sql = format!("SELECT t.id FROM scarlett_threads t WHERE t.id = $1 AND {predicate}");
    sqlx::query_scalar::<_, String>(&sql)
        .bind(session_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(pool)
        .await
}

async fn read_goal(
    pool: &PgPool,
    thread: &str,
    scope: Option<&ProjectScope>,
) -> Result<Value, sqlx::Error> {
    let value = if let Some(scope) = scope {
        let predicate = super::lifecycle::thread_scope_predicate("$3", "$4");
        let sql = format!(
            "SELECT s.value FROM scarlett_thread_state s \
             JOIN scarlett_threads t ON t.id = s.\"threadId\" \
             WHERE s.\"threadId\" = $1 AND s.type = $2 AND {predicate}"
        );
        sqlx::query_scalar::<_, Value>(&sql)
            .bind(thread)
            .bind(GOAL_STATE_TYPE)
            .bind(scope.org_id())
            .bind(scope.project_id())
            .fetch_optional(pool)
            .await?
    } else {
        sqlx::query_scalar(GOAL_SQL)
            .bind(thread)
            .bind(GOAL_STATE_TYPE)
            .fetch_optional(pool)
            .await?
            .flatten()
    };
    Ok(match value {
        Some(value) => json!({"goal": mutations::api_goal(value)}),
        None => json!({}),
    })
}

fn removed_scope(request: &Request) -> bool {
    hono_query_pairs(request)
        .iter()
        .any(|(key, _)| key == "sessionScope")
}

fn removed_scope_response(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"sessionScope","message":REMOVED_SCOPE}]
        }),
        headers,
    )
}

fn storage_error(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller goal read failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading controller goal"}),
        headers,
    )
}

#[cfg(test)]
mod tests {}
