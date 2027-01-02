use std::sync::Arc;

use axum::Extension;
use axum::Router;
use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next, from_fn};
use axum::response::Response;
use scarlett_runtime::dispatcher::slots::RunSlots;
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Notify;
use url::{Host, Url};

use super::*;
#[path = "../agents/agent-api-routes.rs"]
mod agent_api_routes;
#[path = "../agents/agent-mutations.rs"]
mod agent_mutations;
#[path = "../agents/agent-objective.rs"]
mod agent_objective;
#[path = "../agents/agent-reads.rs"]
mod agent_reads;
#[path = "api-agent-controller-routes.rs"]
mod api_agent_controller_routes;
#[path = "api-auth-routes.rs"]
mod api_auth_routes;
#[path = "api-background-task-routes.rs"]
mod api_background_task_routes;
#[path = "api-builder-routes.rs"]
mod api_builder_routes;
#[path = "api-data-routes.rs"]
mod api_data_routes;
#[path = "api-mcp-routes.rs"]
mod api_mcp_routes;
#[path = "api-memory-routes.rs"]
mod api_memory_routes;
#[path = "api-root-routes.rs"]
mod api_root_routes;
#[path = "api-schedule-routes.rs"]
mod api_schedule_routes;
#[path = "api-score-routes.rs"]
mod api_score_routes;
#[path = "../evaluations/api-stored-routes.rs"]
mod api_stored_routes;
#[path = "api-agent-builder-routes.rs"]
mod api_agent_builder_routes;
#[path = "api-provider-routes.rs"]
mod api_provider_routes;
#[path = "../github/github-repos.rs"]
mod github_repos;
#[path = "../cost/cost-routes.rs"]
mod cost_routes;
#[path = "../models/model-config-routes.rs"]
mod model_config_routes;
#[path = "../observability/telemetry-activity.rs"]
mod telemetry_activity;
#[path = "api-vector-routes.rs"]
mod factory_vector_routes;
#[path = "web-health-routes.rs"]
mod web_health_routes;
#[path = "../run_api/runs/production.rs"]
mod factory_run_api_run_production;
#[path = "web-project-routes.rs"]
mod web_project_routes;
#[path = "web-session-intake-routes.rs"]
mod web_session_intake_routes;
#[path = "web-source-control-routes.rs"]
mod web_source_control_routes;
#[path = "web-status-routes.rs"]
mod web_status_routes;
#[path = "web-telemetry-routes.rs"]
mod web_telemetry_routes;
#[path = "../intake/webhook-routes.rs"]
mod webhook_routes;
#[path = "../github/github-project-reads.rs"]
mod github_project_reads;
#[path = "../github/github-subscriptions-read.rs"]
mod github_subscriptions;
#[path = "../source_control/verification.rs"]
mod verification;
#[cfg(test)]
#[path = "router-gate-tests.rs"]
mod gate_tests;
#[cfg(test)]
#[path = "web-method-tests.rs"]
mod web_method_tests;

async fn native_route_registry_guard(
    State(original): State<Original>,
    request: Request,
    next: Next,
) -> Response {
    let decoded;
    let routed = match request.extensions().get::<super::contract::DecodedPath<'static>>() {
        Some(path) => path,
        None => {
            decoded = super::contract::DecodedPath::new(
                super::stored_agents::hono_routed_path(request.uri().path()),
            );
            &decoded
        }
    };
    if matches!(&original, Original::Disabled)
        && request.uri().path() != "/install"
        && !request.uri().path().starts_with("/install/")
        && !route_registry_api::registered_request_decoded(&request, routed)
    {
        return route_registry_api::fallback(State(original), request).await;
    }
    next.run(request).await
}

pub(super) fn head_body() -> Body {
    Body::from_stream(futures_util::stream::empty::<
        Result<axum::body::Bytes, std::convert::Infallible>,
    >())
}

async fn request_gate(mut request: Request, next: Next) -> Response {
    let is_head = request.method() == Method::HEAD;
    if request.uri().path() == "/api" || request.uri().path().starts_with("/api/") {
        return super::gate::handle(request, next).await;
    }
    let path = request.uri().path();
    if signed_browser_origin_refused(&request) {
        return native_json(StatusCode::FORBIDDEN, json!({"error":"origin_not_allowed"}), request.headers());
    }
    let manual_start = request.method() == Method::POST
        && super::contract::path_matches("/web/factory/projects/{id}/runs/start", path);
    let source_sessions = matches!(*request.method(), Method::GET | Method::HEAD | Method::POST)
        && super::contract::path_matches("/web/source-control/projects/{id}/sessions", path);
    let user_mutation = scoped_web_mutation(request.method(), path);
    let metrics_read = matches!(*request.method(), Method::GET | Method::HEAD)
        && super::contract::path_matches("/web/factory/projects/{id}/metrics", path);
    let needs_user = manual_start || source_sessions || user_mutation || metrics_read;
    if needs_user
        && super::contract::principal::has_explicit_credential(&request)
        && request.extensions().get::<super::contract::ApiPrincipal>().is_none()
    {
        let Some(storage) = request.extensions().get::<ProjectReads>() else {
            return internal_error(request.headers());
        };
        let principal = match super::contract::ApiPrincipal::resolve(&storage.pool, &request, jiff::Timestamp::now()).await {
            Ok(principal) => principal,
            Err(error) => return error.encode_agent_api(),
        };
        request.extensions_mut().insert(principal);
    }
    if needs_user {
        if let Some(principal) = request.extensions().get::<contract::ApiPrincipal>() {
            if let Err(error) = principal.require_user() {
                return error.encode_agent_api();
            }
        } else if auth::sign_in_configured(request.extensions()) {
            return unauthorized(request.headers());
        }
    }
    if intake_catalog::scoped_path(request.uri().path()) {
        if let Err(response) = intake_catalog::authenticate(&mut request).await {
            return response;
        }
    }
    if request_gate::rejects_remote_loopback_impersonation(&request) {
        return unauthorized(request.headers());
    }
    if request.method() == Method::QUERY
        && let Some(denial) = request_gate::board_query(&mut request)
    {
        return denial;
    }
    if let Some(mut response) = native_request_gate(&request) {
        if is_head {
            *response.body_mut() = Body::empty();
        }
        return response;
    }
    if is_head {
        *request.method_mut() = Method::GET;
    }
    let mut response = next.run(request).await;
    if is_head {
        *response.body_mut() = head_body();
    }
    response
}

fn scoped_web_mutation(method: &Method, path: &str) -> bool {
    let matches = |pattern| contract::path_matches(pattern, path);
    match *method {
        Method::POST => [
            "/web/factory/projects/{id}/decisions/{decision_id}/approve",
            "/web/factory/projects/{id}/decisions/{decision_id}/dismiss",
            "/web/factory/projects/{id}/decisions/{decision_id}/retry",
            "/web/factory/projects/{id}/source-control-connections/{connection_id}/repositories",
        ].into_iter().any(matches),
        Method::PATCH => matches("/web/factory/work-items/{id}"),
        Method::DELETE => matches("/web/factory/work-items/{id}")
            || matches("/web/factory/projects/{id}/source-control-connections/{connection_id}"),
        _ => false,
    }
}

pub(super) fn signed_browser_origin_refused(request: &Request) -> bool {
    !matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS | Method::QUERY)
        && (contract::principal::has_session_cookie(request.headers())
            || request.extensions().get::<contract::ApiPrincipal>()
                .is_some_and(|principal| matches!(principal.kind(), contract::PrincipalKind::Session { .. })))
        && !run_api::terminal::origin_allowed(request.headers())
}

async fn projects_or_original(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    match projects::list(&storage.pool, "local", storage.integrations).await {
        Ok(body) => native_json(StatusCode::OK, body, request.headers()),
        Err(error) => {
            tracing::error!("Native projects storage error: {error}");
            internal_error(request.headers())
        }
    }
}

async fn project_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() == Method::PATCH {
        let Ok(Path(id)) = path else {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({ "error": "Project not found" }),
                request.headers(),
            );
        };
        return patch_project(&storage.pool, &id, request).await;
    }
    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        );
    };
    match projects::get(&storage.pool, "local", &id).await {
        Ok(Some(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native project storage error: {error}");
            internal_error(request.headers())
        }
    }
}

fn internal_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "error": "Internal Server Error" }),
        headers,
    )
}

fn internal_error_message(message: impl Into<String>, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "error": "internal_error", "message": message.into() }),
        headers,
    )
}

fn unauthorized(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::UNAUTHORIZED,
        json!({ "error": "unauthorized" }),
        headers,
    )
}

async fn readiness(
    Extension(storage): Extension<ProjectReads>,
    dispatcher: Option<Extension<tokio::task::AbortHandle>>,
) -> (StatusCode, axum::Json<serde_json::Value>) {
    let paused = storage.dispatch_pause.refresh().await;
    if !storage.dispatch_enabled || dispatcher.is_some_and(|Extension(handle)| handle.is_finished())
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({
                "status":"unavailable","reason":"dispatcher_inactive","dispatch_paused":paused
            })),
        );
    }
    let check = sqlx::query(
        "SELECT 1 FROM projects, factory_run_bindings, factory_pending_starts, scarlett_threads LIMIT 0",
    ).execute(&storage.pool);
    match tokio::time::timeout(std::time::Duration::from_secs(2), check).await {
        Ok(Ok(_)) => (
            StatusCode::OK,
            axum::Json(json!({"status":"ready","dispatch_paused":paused})),
        ),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"status":"unavailable","dispatch_paused":paused})),
        ),
    }
}

async fn health_or_original(State(original): State<Original>, request: Request) -> Response {
    match *request.method() {
        Method::GET => health::get(request.headers()),
        Method::OPTIONS => health::options(request.headers()),
        _ => route_registry_api::fallback(State(original), request).await,
    }
}
async fn user_session_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    match *request.method() {
        Method::GET => {
            session_reads_project::user_session_handle(Extension(storage), path, request)
                .await
        }
        Method::DELETE => {
            session_mutations::delete(Extension(storage), path, request).await
        }
        _ => route_registry_api::fallback(State(original), request).await,
    }
}

async fn source_control_catalog(
    Extension(storage): Extension<ProjectReads>,
    Path(project_id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if !plain_loopback_request(&request) {
        return native_json(StatusCode::FORBIDDEN, json!({"error":"Forbidden"}), headers);
    }
    let gitlab = match storage.live_gitlab("local").await {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(%error, "GitLab catalog credential lookup failed");
            None
        }
    };
    match source_control_reads::catalog(
        &storage.pool,
        "local",
        &project_id,
        storage.integrations,
        gitlab.as_ref().map(|client| client.endpoint_host()),
        gitlab.as_ref().and_then(|client| client.oauth_connection_id()),
    )
    .await
    {
        Ok(Some(mut body)) => {
            if storage.github_token.is_some() {
                body["githubTokenConfigured"] = json!(true);
            }
            if gitlab.is_some() {
                body["gitlabTokenConfigured"] = json!(true);
            }
            native_json(StatusCode::OK, body, headers)
        }
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found"}),
            headers,
        ),
        Err(error) => {
            tracing::error!("Native repository catalog read failed: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
                headers,
            )
        }
    }
}

fn loopback_get_project_id(
    path: Result<Path<String>, PathRejection>,
    request: &Request,
) -> Result<String, Response> {
    if request.method() != Method::GET {
        return Err(request_gate::not_found(request));
    }
    if !plain_loopback_request(request) {
        return Err(unauthorized(request.headers()));
    }
    path.map(|Path(id)| id).map_err(|_| {
        native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        )
    })
}

async fn source_control_connections_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let project_id = match loopback_get_project_id(path, &request) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match source_control_reads::connections(
        &storage.pool,
        "local",
        &project_id,
        storage.integrations,
    )
    .await
    {
        Ok(Some(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native source-control connection read failed: {error}");
            internal_error(request.headers())
        }
    }
}

async fn source_control_connection_create(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project_id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        );
    };
    source_control_connection_create::handle(storage, &project_id, request).await
}

async fn source_control_settings_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(repository_id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "project_repository_not_found" }),
            request.headers(),
        );
    };
    if let Some(message) = projects::pg_uuid_syntax_error(&repository_id) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({ "error": "invalid_request", "message": message }),
            request.headers(),
        );
    }
    match source_control_reads::settings(&storage.pool, "local", &repository_id).await {
        Ok(Some(body)) if body.get("error").is_some() => {
            native_json(StatusCode::CONFLICT, body, request.headers())
        }
        Ok(Some(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "project_repository_not_found" }),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native source-control settings read failed: {error}");
            internal_error_message(error.to_string(), request.headers())
        }
    }
}

async fn source_control_settings_write_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return request_gate::not_found(&request);
    }
    if !local_mutation_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(repository_id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "project_repository_not_found" }),
            request.headers(),
        );
    };
    source_control_settings_write_route::handle(storage, &repository_id, request).await
}

pub(super) const BODY_LIMIT: usize = 4_718_592;

async fn patch_project(pool: &PgPool, id: &str, request: Request) -> Response {
    use project_patch::ProjectPatch;
    let (parts, body) = request.into_parts();
    let invalid = |status, message| native_json(status, json!({"error": message}), &parts.headers);
    if body
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return invalid(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    }
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return invalid(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large"),
    };
    if !projects::is_uuid(id) {
        return invalid(StatusCode::NOT_FOUND, "Project not found");
    }
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let Some(patch) = serde_json::from_str(text)
        .ok()
        .and_then(ProjectPatch::parse)
    else {
        return invalid(StatusCode::BAD_REQUEST, "invalid_project");
    };
    match projects::update(pool, "local", id, patch).await {
        Ok(Some(project)) => native_json(StatusCode::OK, project, &parts.headers),
        Ok(None) => invalid(StatusCode::NOT_FOUND, "Project not found"),
        Err(error) => {
            tracing::error!("Native project update failed: {error}");
            invalid(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
        }
    }
}

async fn environment_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use environment::Read;

    let patch = request.method() == Method::PATCH;
    if !patch && request.method() != Method::GET {
        return request_gate::not_found(&request);
    }
    if patch && !local_mutation_request(&request) || !patch && !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        );
    };
    if patch {
        return environment_patch_route::handle(storage, &id, request).await;
    }
    match environment::get(&storage.pool, "local", &id, storage.integrations).await {
        Ok(Read::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Read::NotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native environment storage error: {error}");
            internal_error(request.headers())
        }
    }
}

#[derive(serde::Deserialize)]
struct BuildProjectPath {
    id: String,
}

async fn local_build_unavailable_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<BuildProjectPath>, PathRejection>,
    request: Request,
) -> Response {
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(BuildProjectPath { id })) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        );
    };
    match build_history::read(&storage.pool, "local", &id).await {
        Ok(read) => native_json(StatusCode::NOT_FOUND, read.body(), request.headers()),
        Err(error) => {
            tracing::error!("Native local build lookup storage error: {error}");
            internal_error(request.headers())
        }
    }
}

async fn audit_route(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use audit_read::Read;

    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        );
    };
    let query = hono_query_pairs(&request);
    let pairs = query
        .iter()
        .map(|(key, value)| (key.as_ref(), value.as_ref()));
    match audit_read::get(&storage.pool, &id, "local", pairs).await {
        Ok(Read::Reply { status, body }) => native_json(status, body, request.headers()),
        Err(error) => {
            tracing::error!("Native audit read error: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": error.to_string()}),
                request.headers(),
            )
        }
    }
}

async fn work_items_or_original(
    Extension(storage): Extension<ProjectReads>,
    Extension(cache): Extension<Arc<board_cursors::Cache>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use work_item_reads::{WorkItemRead, WorkItemReadError};

    let id = match loopback_get_project_id(path, &request) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let query = hono_query_pairs(&request);
    let result = match request.uri().path().rsplit('/').next() {
        Some("activity") => {
            work_item_reads::get_activity(&storage.pool, &cache, "local", &id, &query).await
        }
        Some("filter-options") => {
            work_item_reads::get_filter_options(&storage.pool, &cache, "local", &id).await
        }
        _ => work_item_reads::get(&storage.pool, &cache, "local", &id, &query).await,
    };
    match result {
        Ok(WorkItemRead::Snapshot(snapshot)) => match snapshot.respond(request.headers()) {
            Ok(response) => response,
            Err(error) => {
                tracing::error!("Native work item snapshot error: {error}");
                internal_error_message(error.to_string(), request.headers())
            }
        },
        Ok(WorkItemRead::Hashed(body)) => {
            match http_snapshot::hashed_plain(body, request.headers()) {
                Ok(response) => response,
                Err(error) => {
                    tracing::error!("Native work item activity error: {error}");
                    internal_error_message(error.to_string(), request.headers())
                }
            }
        }
        Ok(WorkItemRead::Delta(body)) => {
            match http_snapshot::send_delta(&body, request.headers()) {
                Ok(response) => response,
                Err(error) => {
                    tracing::error!("Native board delta error: {error}");
                    internal_error_message(error.to_string(), request.headers())
                }
            }
        }
        Ok(WorkItemRead::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        ),
        Ok(WorkItemRead::InvalidQuery(error)) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": error}),
            request.headers(),
        ),
        Err(error @ (WorkItemReadError::MissingWorkItem { .. } | WorkItemReadError::Js(_))) => {
            internal_error_message(error.to_string(), request.headers())
        }
        Err(error) => {
            tracing::error!("Native work item lookup error: {error}");
            internal_error_message(error.to_string(), request.headers())
        }
    }
}

async fn work_item_starters_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use work_item_starters::Read;

    let id = match loopback_get_project_id(path, &request) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match work_item_starters::read(&storage.pool, "local", &id).await {
        Ok(Read::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Read::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        ),
        Ok(Read::CorruptLinkage {
            board_id,
            work_item_id,
        }) => internal_error_message(
            format!("Board item {board_id} has no work item {work_item_id}."),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native work item starters error: {error}");
            internal_error_message(error.to_string(), request.headers())
        }
    }
}

async fn session_rows_or_original(
    Extension(storage): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<agent_controller::Registry>>,
    Extension(live_runs): Extension<
        Arc<scarlett_runtime::live_sessions::live_runs::LiveRunRegistry>,
    >,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use session_rows::Read;

    let id = match loopback_get_project_id(path, &request) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let integrations = storage.integrations;
    let snapshot = if request.uri().path().ends_with("/session-activity") {
        session_rows::activity(&storage.pool, &id, integrations).await
    } else {
        let query = hono_query_pairs(&request);
        session_rows::get(
            &storage.pool,
            &id,
            &query,
            integrations,
            &live_runs,
            &registry,
        )
        .await
    };
    let headers = request.headers();
    match snapshot {
        Ok(Read::Native(body)) => match http_snapshot::hashed(body, headers) {
            Ok(response) => response,
            Err(error) => {
                tracing::error!("Native session rows snapshot error: {error}");
                internal_error_message(error.to_string(), headers)
            }
        },
        Ok(Read::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            headers,
        ),
        Ok(Read::InvalidQuery) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_session_rows_query"}),
            headers,
        ),
        Ok(Read::ServerError(message)) => internal_error_message(message, headers),
        Err(error) => {
            tracing::error!("Native session rows error: {error}");
            internal_error_message(error.to_string(), headers)
        }
    }
}

async fn thresholds_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let id = match loopback_get_project_id(path, &request) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match queue_health::get(&storage.pool, "local", &id).await {
        Ok(Some(body)) => native_raw_json(StatusCode::OK, body, request.headers()),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native queue health storage error: {error}");
            internal_error(request.headers())
        }
    }
}

async fn decisions_route(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use decision_list::Read;

    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        );
    };
    let query = hono_query_pairs(&request);
    match decision_list::read(&storage.pool, "local", &id, &query).await {
        Ok(Read::Found(body)) => native_raw_json(StatusCode::OK, body, request.headers()),
        Ok(Read::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        ),
        Ok(Read::InvalidCursor) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_cursor"}),
            request.headers(),
        ),
        Ok(Read::CorruptLinkage {
            board_id,
            work_item_id,
        }) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "error": "internal_error",
                "message": format!("Board item {board_id} has no work item {work_item_id}."),
            }),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native decision list read error: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": error.to_string()}),
                request.headers(),
            )
        }
    }
}

async fn run_queue_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let id = match loopback_get_project_id(path, &request) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let slots = storage.dispatch_enabled.then(|| {
        let run_slots = RunSlots::new(&storage.run_slots, storage.dispatch_limits);
        run_queue::Slots {
            automated: run_queue::SlotUsage {
                in_use: run_slots.in_use,
                cap: run_slots.cap,
            },
            interactive: run_queue::SlotUsage {
                in_use: run_slots.interactive.in_use,
                cap: run_slots.interactive.cap,
            },
        }
    });
    match run_queue::read(&storage.pool, "local", &id, slots).await {
        Ok(run_queue::Read::Found(body)) => {
            native_json(StatusCode::OK, body, request.headers())
        }
        Ok(run_queue::Read::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Ok(run_queue::Read::CorruptLinkage {
            board_id,
            work_item_id,
        }) => internal_error_message(
            format!("Board item {board_id} has no work item {work_item_id}."),
            request.headers(),
        ),
        Ok(run_queue::Read::NeedsMigration) => native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "error": "run_queue_migration_required",
                "message": "The run queue needs a database migration before it can be read. Apply the current Factory database migrations and retry."
            }),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native run queue storage error: {error}");
            internal_error_message(error.to_string(), request.headers())
        }
    }
}

async fn metrics_route(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use metrics_route::Overview;

    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        );
    };
    let Ok(auth) = request_auth::resolve_request_auth(&request) else {
        return unauthorized(request.headers());
    };
    let Some(project) = uuid::Uuid::parse_str(&id).ok().filter(|project| {
        auth.project_id.is_none_or(|scope| scope == *project)
            && request.extensions().get::<contract::ApiPrincipal>()
                .is_none_or(|principal| principal.allows_project(*project))
    }) else {
        return native_json(StatusCode::NOT_FOUND, json!({"error":"Project not found"}), request.headers());
    };
    match metrics_route::get(&storage.pool, &auth.org_id, &project.to_string(), request.uri().query()).await {
        Ok(Overview::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Overview::NotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native metrics read error: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": error.to_string()}),
                request.headers(),
            )
        }
    }
}

async fn intake_rules_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use intake_rules::IntakeRouteList;

    if request.method() == Method::POST {
        return intake_route_edit::create(Extension(storage), path, request).await;
    }
    if request.method() != Method::GET {
        return request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            intake_rules::project_not_found_body(),
            request.headers(),
        );
    };
    let query = hono_query_pairs(&request);
    let board_key = query
        .iter()
        .find_map(|(key, value)| (key == "boardKey").then_some(value.as_ref()));
    let (status, body) = match intake_rules::list_intake_routes(
        &storage.pool,
        "local",
        &id,
        board_key,
    )
    .await
    {
        Ok(IntakeRouteList::Listed(routes)) => (
            StatusCode::OK,
            json!({ "intakeRoutes": routes, "canEdit": true }),
        ),
        Ok(IntakeRouteList::ProjectNotFound) => (
            StatusCode::NOT_FOUND,
            intake_rules::project_not_found_body(),
        ),
        Ok(IntakeRouteList::InvalidBoardKey(message)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            intake_rules::invalid_board_key_body(&message),
        ),
        Err(error) => {
            tracing::error!("Native intake rules error: {error}");
            return internal_error_message(error.to_string(), request.headers());
        }
    };
    native_json(status, body, request.headers())
}

async fn features_or_original(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let mcp_enabled = mcp_metadata::routes_enabled(storage.mcp_configuration.as_deref());
    features::get(request.headers(), mcp_enabled)
}

#[cfg(target_os = "linux")]
pub(crate) async fn ensure_github_project_schema(
    pool: &PgPool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    github_project_reads::git::ensure_schema(pool).await
}

pub fn router(
    projects: ProjectReads,
    feed: Arc<Feed>,
    stage_wake: Arc<Notify>,
    original: Original,
    runtime: super::DispatchRuntime,
) -> Router {
    let config = providers::ProviderRegistryConfig::from_launch_environment();
    config.start_revocation_retries(projects.pool.clone(), runtime.registry.shutdown_receiver());
    router_with_provider_registry(projects, feed, stage_wake, original, runtime, config)
}

pub(super) fn router_with_provider_registry(
    projects: ProjectReads,
    feed: Arc<Feed>,
    stage_wake: Arc<Notify>,
    original: Original,
    runtime: super::DispatchRuntime,
    provider_registry: providers::ProviderRegistryConfig,
) -> Router {
    let vault = super::run_api::vault::production(&projects);
    let skills_enabled = matches!(
        crate::launch_environment::var("SCARLETT_SKILLS_SH_ENABLED").as_deref(),
        Some("true" | "1")
    );
    let skills_base = skills_enabled
        .then(|| configured_loopback_upstream("SCARLETT_SKILLS_SH_API_BASE"))
        .flatten();
    let boards = board_routes::router(original.clone());
    let integration_readiness = Arc::clone(&projects.integrations_readiness);
    let install = super::run_api::installation::router(
        projects.pool.clone(),
        projects.sandbox_env_key.clone(),
        projects.provider_check_client.clone(),
    );
    let run_api_pool = projects.pool.clone();
    let routes = Router::<Original>::new()
        .merge(install.with_state(()))
        .merge(
            super::run_api_definitions::router(super::run_api_definitions::production_state(
                run_api_pool,
            ))
            .with_state(()),
        )
        .merge(verification::routes())
        .merge(super::run_api::terminal::router())
        .merge(api_root_routes::router())
        .merge(super::contract::agent_api::agents::router())
        .merge(agent_api_routes::router())
        .merge(super::contract::agent_api::speech::router())
        .merge(api_auth_routes::router())
        .merge(api_background_task_routes::stream_router())
        .merge(api_auth_routes::fallback_routes())
        .merge(api_mcp_routes::router())
        .merge(auth::ma19_system::router())
        .merge(api_builder_routes::router())
        .merge(api_schedule_routes::router())
        .merge(web_health_routes::router())
        .merge(web_telemetry_routes::router())
        .merge(model_config_routes::router())
        .merge(webhook_routes::router(Arc::clone(
            &integration_readiness,
        )))
        .merge(api_data_routes::router())
        .merge(
            super::run_api::configuration::configuration_http::router(projects.pool.clone())
                .with_state(()),
        )
        .merge(api_stored_routes::router())
        .merge(web_status_routes::router(Arc::clone(
            &integration_readiness,
        )))
        .merge(web_voice::routes())
        .merge(web_jira_routes::router())
        .merge(web_project_routes::router(boards))
        .merge(api_score_routes::router())
        .merge(api_agent_controller_routes::router())
        .merge(api_memory_routes::router(&projects.pool))
        .merge(web_session_intake_routes::router())
        .merge(factory_vector_routes::router())
        .merge(api_agent_builder_routes::router())
        .merge(api_provider_routes::router(provider_registry))
        .merge(super::contract::agent_api::channels::routes().with_state(()))
        .merge(super::contract::agent_api::a2a::routes().with_state(()))
        .merge(super::contract::agent_api::channels::channel_routes().with_state(()))
        .merge(web_source_control_routes::router())
        .merge(
            super::run_api::insights::routes(super::run_api::insights::InsightsState::postgres(
                projects.pool.clone(),
            ))
            .with_state(()),
        )
        .merge(super::run_api::model_routes::router(projects.clone()))
        .merge(
            super::run_api::production::router(
                projects.clone(),
                runtime.registry.clone(),
                runtime.turns.clone(),
            )
            .with_state(()),
        )
        .merge(super::run_api::run_artifacts::router(projects.pool.clone()))
        .merge(super::run_api::system_operations::router(&projects).with_state(()))
        .merge(super::run_api::sandbox_operations::production_router(projects.pool.clone()))
        .merge(super::run_api::pull_requests::router(projects.pool.clone()))
        .merge(super::run_api::board_outcomes::router())
        .merge(super::run_api::automations::router(projects.pool.clone()))
        .merge(vault.with_state(()))
        .merge(crate::vault::production(&projects.pool).with_state(()))
        .merge(
            super::run_api::runs::router(super::run_api::runs::RunsState {
                access: Arc::new(factory_run_api_run_production::ProductionAccess),
                store: Arc::new(super::run_api::runs_store::PgRunStore::new(
                    projects.pool.clone(),
                )),
            })
            .with_state(()),
        )
        .merge(
            super::run_api::control::routes(super::run_api::control::ControlApi::production(
                Arc::new(scarlett_runtime::api_runs::pg_control::PgControlStore::new(
                    projects.pool.clone(),
                )),
                Arc::new(super::run_api::control_presenter::NativeRunPresenter::new(
                    projects.pool.clone(),
                )),
                projects.pool.clone(),
            ))
            .with_state(()),
        )
        .fallback(route_registry_api::fallback)
        .layer(from_fn(super::contract::dispatch))
        .layer(middleware::from_fn_with_state(
            original.clone(),
            native_route_registry_guard,
        ))
        .layer(Extension(Arc::new(
            stored_agents::models::Selections::new(projects.pool.clone()),
        )))
        .layer(Extension(Arc::new(board_cursors::Cache::default())))
        .layer(Extension(Arc::new(super::processor_registry::ProcessorRegistry::builtins())))
        .layer(Extension(runtime.registry))
        .layer(Extension(runtime.turns))
        .layer(Extension(runtime.live_runs))
        .layer(Extension(super::run_api::terminal::Access(Arc::new(
            super::run_api::terminal::DatabaseAccess::new(projects.pool.clone()),
        ))))
        .layer(Extension(feed))
        .layer(Extension(stage_wake))
        .layer(from_fn(request_gate))
        .layer(Extension(projects))
        .layer(from_fn(super::contract::outside_api_dispatch))
        .with_state::<()>(original);
    let routes = if let Some(base) = skills_base {
        routes.layer(Extension(
            super::workspaces::SkillsRegistry(base),
        ))
    } else {
        routes
    };
    routes
}

fn configured_loopback_upstream(name: &str) -> Option<String> {
    crate::launch_environment::var(name)
        .map(|value| loopback_upstream(&value).unwrap_or_else(|| "http://127.0.0.1:0".to_owned()))
}

fn loopback_upstream(value: &str) -> Option<String> {
    let parsed = Url::parse(value).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.host().is_some_and(|host| match host {
            Host::Ipv4(address) => address.is_loopback(),
            Host::Ipv6(address) => address.is_loopback(),
            Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
        })
    {
        return None;
    }
    let mut base = parsed.to_string();
    while base.ends_with('/') {
        base.pop();
    }
    Some(base)
}
