use axum::{
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::json;
use sqlx::PgPool;

use super::{
    Original, ProjectReads, Registry, controller_not_found, native_json, original,
    plain_loopback_request, session_not_started,
};
use crate::units::{
    factory_session_model_policy as model_context,
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
    hono_query_pairs,
};

const LOCAL: &str = "local";
const RESOURCES_SQL: &str = "SELECT DISTINCT \"resourceId\" FROM mastra_threads \
    WHERE NOT COALESCE(metadata @> '{\"forkedSubagent\":true}'::jsonb, false) \
    ORDER BY \"resourceId\"";
const NAMED_SQL: &str = "SELECT \"resourceId\" FROM mastra_threads WHERE id = $1";
const SCOPED_SQL: &str = "SELECT id FROM mastra_threads WHERE \"resourceId\" = $1 \
    AND NOT COALESCE(metadata @> '{\"forkedSubagent\":true}'::jsonb, false) LIMIT 1";

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Policy(#[from] model_context::PolicyDenial),
}

enum Outcome {
    Known(Vec<String>),
    NotStarted(String),
}

pub(super) async fn handle(
    original_state: Original,
    storage: ProjectReads,
    registry: &Registry,
    controller_id: &str,
    session_id: &str,
    request: Request,
) -> Response {
    if !matches!(original_state, Original::Disabled) {
        return original::proxy(State(original_state), request).await;
    }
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
    let integrations = integrations(&storage);
    let live_resource = registry.resource_for(&session_id).await;
    let resource = match guarded_session_resource_with_live(
        &storage.pool,
        &session_id,
        integrations,
        live_resource.as_deref(),
    )
    .await
    {
        Ok(Some(resource)) if !resource.is_empty() => resource,
        Ok(_) => return session_not_found(headers),
        Err(error) => return storage_error(error, headers),
    };
    if removed_scope(&request) {
        return invalid_scope(headers);
    }
    if controller_id != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller_id),
            headers,
        );
    }
    let outcome = resources(
        &storage.pool,
        &session_id,
        &resource,
        live_resource.is_some(),
        integrations,
    )
    .await;
    match outcome {
        Ok(Outcome::Known(ids)) => native_json(StatusCode::OK, json!({"resourceIds":ids}), headers),
        Ok(Outcome::NotStarted(session)) => native_json(
            StatusCode::NOT_FOUND,
            session_not_started(&session),
            headers,
        ),
        Err(ReadError::Storage(error)) => storage_error(error, headers),
        Err(ReadError::Policy(denial)) => policy_error(denial, headers),
    }
}

async fn resources(
    pool: &PgPool,
    session_id: &str,
    resource: &str,
    live: bool,
    integrations: &[&str],
) -> Result<Outcome, ReadError> {
    if !live && !recoverable(pool, session_id, resource).await? {
        return Ok(Outcome::NotStarted(session_id.to_owned()));
    }
    if let Err(denial) = model_context::check_authority(
        pool,
        LOCAL,
        model_context::Address {
            session: session_id,
            resource,
            thread: session_id,
        },
        integrations,
    )
    .await?
    {
        return Err(ReadError::Policy(denial));
    }
    sqlx::query_scalar::<_, String>(RESOURCES_SQL)
        .fetch_all(pool)
        .await
        .map(Outcome::Known)
        .map_err(ReadError::from)
}

async fn recoverable(pool: &PgPool, session_id: &str, resource: &str) -> Result<bool, sqlx::Error> {
    let named: Option<String> = sqlx::query_scalar(NAMED_SQL)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
    if named.as_deref() == Some(resource) {
        return Ok(true);
    }
    let scoped: Option<String> = sqlx::query_scalar(SCOPED_SQL)
        .bind(resource)
        .fetch_optional(pool)
        .await?;
    Ok(scoped.is_some())
}

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"][..]
    } else {
        &["github"][..]
    }
}

fn removed_scope(request: &Request) -> bool {
    hono_query_pairs(request)
        .iter()
        .any(|(key, _)| key == "sessionScope")
}

fn invalid_scope(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error":"Invalid query parameters",
            "issues":[{
                "field":"sessionScope",
                "message":"sessionScope was removed; address the session by sessionId"
            }]
        }),
        headers,
    )
}

fn session_not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Session not found"}),
        headers,
    )
}

fn policy_error(denial: model_context::PolicyDenial, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":denial.to_string()}),
        headers,
    )
}

fn storage_error(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller resource view failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error listing controller resource IDs"}),
        headers,
    )
}
