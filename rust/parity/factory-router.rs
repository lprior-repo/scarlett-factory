use std::sync::Arc;

use axum::Extension;
use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next, from_fn};
use axum::response::Response;
use axum::{
    Router,
    routing::{any, get, post, put},
};
use factory_dispatcher::slots::RunSlots;
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Notify;

use super::*;
#[path = "factory-agent-objective.rs"]
mod agent_objective;
#[path = "factory-agent-reads.rs"]
mod agent_reads;
#[cfg(test)]
#[path = "factory-channel-accounts-tests.rs"]
mod channel_accounts_tests;
#[path = "factory-github-repos.rs"]
mod factory_github_repos;
#[path = "factory-telemetry-activity.rs"]
mod factory_telemetry_activity;
#[path = "factory-github-project-reads.rs"]
mod github_project_reads;
#[path = "factory-github-subscriptions-read.rs"]
mod github_subscriptions;
#[path = "factory-verification.rs"]
mod verification;

async fn native_route_registry_guard(
    State(original): State<Original>,
    request: Request,
    next: Next,
) -> Response {
    let routed = super::factory_mastra_api_stored_agents::hono_routed_path(request.uri().path());
    if matches!(&original, Original::Disabled)
        && !factory_route_registry::registered_request(&request, &routed)
    {
        return factory_route_registry::fallback(State(original), request).await;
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
        return super::factory_mastra_api_gate::handle(request, next).await;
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

async fn projects_or_original(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    match factory_projects::list(&storage.pool, "local", storage.integrations).await {
        Ok(body) => native_json(StatusCode::OK, body, request.headers()),
        Err(error) => {
            eprintln!("Native projects storage error: {error}");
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
    match factory_projects::get(&storage.pool, "local", &id).await {
        Ok(Some(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Err(error) => {
            eprintln!("Native project storage error: {error}");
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

fn native_route_unavailable(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_IMPLEMENTED,
        json!({ "error": "native_route_unavailable" }),
        headers,
    )
}

async fn readiness(
    Extension(storage): Extension<ProjectReads>,
    dispatcher: Option<Extension<tokio::task::AbortHandle>>,
) -> (StatusCode, axum::Json<serde_json::Value>) {
    if !storage.dispatch_enabled || dispatcher.is_some_and(|Extension(handle)| handle.is_finished())
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"status":"unavailable","reason":"dispatcher_inactive"})),
        );
    }
    let check = sqlx::query(
        "SELECT 1 FROM factory_projects, factory_run_bindings, factory_pending_starts, mastra_threads LIMIT 0",
    ).execute(&storage.pool);
    match tokio::time::timeout(std::time::Duration::from_secs(2), check).await {
        Ok(Ok(_)) => (StatusCode::OK, axum::Json(json!({"status":"ready"}))),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"status":"unavailable"})),
        ),
    }
}

async fn health_or_original(State(original): State<Original>, request: Request) -> Response {
    match *request.method() {
        Method::GET => factory_health::get(request.headers()),
        Method::OPTIONS => factory_health::options(request.headers()),
        _ => factory_route_registry::fallback(State(original), request).await,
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
            factory_session_reads_project::user_session_handle(Extension(storage), path, request)
                .await
        }
        Method::DELETE => {
            factory_session_mutations::delete(Extension(storage), path, request).await
        }
        _ => factory_route_registry::fallback(State(original), request).await,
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
    match factory_source_control_reads::catalog(
        &storage.pool,
        "local",
        &project_id,
        storage.integrations,
        storage.gitlab.as_ref().map(|client| client.endpoint_host()),
    )
    .await
    {
        Ok(Some(mut body)) => {
            if storage.github_token.is_some() {
                body["githubTokenConfigured"] = json!(true);
            }
            if storage.gitlab.is_some() {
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
            eprintln!("Native repository catalog read failed: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
                headers,
            )
        }
    }
}

async fn source_control_connections_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(project_id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        );
    };
    match factory_source_control_reads::connections(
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
            eprintln!("Native source-control connection read failed: {error}");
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
    factory_source_control_connection_create::handle(storage, &project_id, request).await
}

async fn source_control_settings_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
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
    if let Some(message) = factory_projects::pg_uuid_syntax_error(&repository_id) {
        return internal_error_message(message, request.headers());
    }
    match factory_source_control_reads::settings(&storage.pool, "local", &repository_id).await {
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
            eprintln!("Native source-control settings read failed: {error}");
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
        return factory_request_gate::not_found(&request);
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
    factory_source_control_settings_write_route::handle(storage, &repository_id, request).await
}

pub(super) const BODY_LIMIT: usize = 4_718_592;

async fn patch_project(pool: &PgPool, id: &str, request: Request) -> Response {
    use factory_project_patch::ProjectPatch;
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
    if !factory_projects::is_uuid(id) {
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
    match factory_projects::update(pool, "local", id, patch).await {
        Ok(Some(project)) => native_json(StatusCode::OK, project, &parts.headers),
        Ok(None) => invalid(StatusCode::NOT_FOUND, "Project not found"),
        Err(error) => {
            eprintln!("Native project update failed: {error}");
            invalid(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
        }
    }
}

async fn environment_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_environment::Read;

    let patch = request.method() == Method::PATCH;
    if !patch && request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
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
        return factory_environment_patch_route::handle(storage, &id, request).await;
    }
    match factory_environment::get(&storage.pool, "local", &id, storage.integrations).await {
        Ok(Read::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Read::NotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Err(error) => {
            eprintln!("Native environment storage error: {error}");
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
    match factory_build_history::read(&storage.pool, "local", &id).await {
        Ok(read) => native_json(StatusCode::NOT_FOUND, read.body(), request.headers()),
        Err(error) => {
            eprintln!("Native local build lookup storage error: {error}");
            internal_error(request.headers())
        }
    }
}

async fn audit_route(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_audit_read::Read;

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
    match factory_audit_read::get(&storage.pool, &id, "local", pairs).await {
        Ok(Read::Reply { status, body }) => native_json(status, body, request.headers()),
        Err(error) => {
            eprintln!("Native audit read error: {error}");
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
    Extension(cache): Extension<Arc<factory_board_cursors::Cache>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_work_item_reads::{WorkItemRead, WorkItemReadError};

    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        );
    };
    let query = hono_query_pairs(&request);
    let result = match request.uri().path().rsplit('/').next() {
        Some("activity") => {
            factory_work_item_reads::get_activity(&storage.pool, &cache, "local", &id, &query).await
        }
        Some("filter-options") => {
            factory_work_item_reads::get_filter_options(&storage.pool, &cache, "local", &id).await
        }
        _ => factory_work_item_reads::get(&storage.pool, &cache, "local", &id, &query).await,
    };
    match result {
        Ok(WorkItemRead::Snapshot(snapshot)) => match snapshot.respond(request.headers()) {
            Ok(response) => response,
            Err(error) => {
                eprintln!("Native work item snapshot error: {error}");
                internal_error_message(error.to_string(), request.headers())
            }
        },
        Ok(WorkItemRead::Hashed(body)) => {
            match factory_http_snapshot::hashed_plain(body, request.headers()) {
                Ok(response) => response,
                Err(error) => {
                    eprintln!("Native work item activity error: {error}");
                    internal_error_message(error.to_string(), request.headers())
                }
            }
        }
        Ok(WorkItemRead::Delta(body)) => {
            match factory_http_snapshot::send_delta(&body, request.headers()) {
                Ok(response) => response,
                Err(error) => {
                    eprintln!("Native board delta error: {error}");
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
            eprintln!("Native work item lookup error: {error}");
            internal_error_message(error.to_string(), request.headers())
        }
    }
}

async fn work_item_starters_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_work_item_starters::Read;

    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        );
    };
    match factory_work_item_starters::read(&storage.pool, "local", &id).await {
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
            eprintln!("Native work item starters error: {error}");
            internal_error_message(error.to_string(), request.headers())
        }
    }
}

async fn session_rows_or_original(
    Extension(storage): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<factory_mastra_api_agent_controller::Registry>>,
    Extension(live_runs): Extension<Arc<factory_live_sessions::live_runs::LiveRunRegistry>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_session_rows::Read;

    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        );
    };
    let integrations = storage.integrations;
    let snapshot = if request.uri().path().ends_with("/session-activity") {
        factory_session_rows::activity(&storage.pool, &id, integrations).await
    } else {
        let query = hono_query_pairs(&request);
        factory_session_rows::get(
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
        Ok(Read::Native(body)) => match factory_http_snapshot::hashed(body, headers) {
            Ok(response) => response,
            Err(error) => {
                eprintln!("Native session rows snapshot error: {error}");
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
            eprintln!("Native session rows error: {error}");
            internal_error_message(error.to_string(), headers)
        }
    }
}

async fn thresholds_or_original(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        );
    };
    match factory_queue_health::get(&storage.pool, "local", &id).await {
        Ok(Some(body)) => native_raw_json(StatusCode::OK, body, request.headers()),
        Ok(None) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Err(error) => {
            eprintln!("Native queue health storage error: {error}");
            internal_error(request.headers())
        }
    }
}

async fn decisions_route(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_decision_list::Read;

    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        );
    };
    let query = hono_query_pairs(&request);
    match factory_decision_list::read(&storage.pool, "local", &id, &query).await {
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
            eprintln!("Native decision list read error: {error}");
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
    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        );
    };
    let slots = storage.dispatch_enabled.then(|| {
        let run_slots = RunSlots::new(&storage.run_slots, storage.dispatch_limits);
        factory_run_queue::Slots {
            automated: factory_run_queue::SlotUsage {
                in_use: run_slots.in_use,
                cap: run_slots.cap,
            },
            interactive: factory_run_queue::SlotUsage {
                in_use: run_slots.interactive.in_use,
                cap: run_slots.interactive.cap,
            },
        }
    });
    match factory_run_queue::read(&storage.pool, "local", &id, slots).await {
        Ok(factory_run_queue::Read::Found(body)) => {
            native_json(StatusCode::OK, body, request.headers())
        }
        Ok(factory_run_queue::Read::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Ok(factory_run_queue::Read::CorruptLinkage {
            board_id,
            work_item_id,
        }) => internal_error_message(
            format!("Board item {board_id} has no work item {work_item_id}."),
            request.headers(),
        ),
        Ok(factory_run_queue::Read::NeedsMigration) => native_route_unavailable(request.headers()),
        Err(error) => {
            eprintln!("Native run queue storage error: {error}");
            internal_error_message(error.to_string(), request.headers())
        }
    }
}

async fn metrics_route(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_metrics_route::Overview;

    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        );
    };
    match factory_metrics_route::get(&storage.pool, "local", &id, request.uri().query()).await {
        Ok(Overview::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Overview::NotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Err(error) => {
            eprintln!("Native metrics read error: {error}");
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
    use factory_intake_rules::IntakeRouteList;

    if request.method() == Method::POST {
        return factory_intake_route_edit::create(Extension(storage), path, request).await;
    }
    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            factory_intake_rules::project_not_found_body(),
            request.headers(),
        );
    };
    let query = hono_query_pairs(&request);
    let board_key = query
        .iter()
        .find_map(|(key, value)| (key == "boardKey").then_some(value.as_ref()));
    let (status, body) = match factory_intake_rules::list_intake_routes(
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
            factory_intake_rules::project_not_found_body(),
        ),
        Ok(IntakeRouteList::InvalidBoardKey(message)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            factory_intake_rules::invalid_board_key_body(&message),
        ),
        Err(error) => {
            eprintln!("Native intake rules error: {error}");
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
        return factory_request_gate::not_found(&request);
    }
    if !plain_loopback_request(&request) {
        return unauthorized(request.headers());
    }
    let mcp_enabled = mcp_metadata::routes_enabled(storage.mcp_configuration.as_deref());
    factory_features::get(request.headers(), mcp_enabled)
}

async fn integration_status_or_original(request: Request) -> Response {
    if request.method() != Method::GET {
        return factory_request_gate::not_found(&request);
    }
    // Platform credentials alone do not register a channel-account integration.
    let channels_unregistered = request.uri().path() == "/web/channel-accounts";
    let platform_unconfigured = || {
        !factory_platform_connect::is_set("MASTRA_PLATFORM_ACCESS_TOKEN")
            && !factory_platform_connect::is_set("MASTRA_PLATFORM_SECRET_KEY")
    };
    if (channels_unregistered || platform_unconfigured())
        && let Some(body) = factory_disabled_integrations::body(request.uri().path())
    {
        return native_raw_json(StatusCode::OK, body, request.headers());
    }
    native_route_unavailable(request.headers())
}

async fn jira_status_or_original(request: Request) -> Response {
    use factory_platform_jira_status::Plan;
    match factory_platform_jira_status::plan(&request) {
        Plan::Respond(response) => return response,
        Plan::List(listing) => {
            if let Some(response) = listing.respond().await {
                return response;
            }
        }
    }
    integration_status_or_original(request).await
}

pub fn router(
    projects: ProjectReads,
    feed: Arc<Feed>,
    stage_wake: Arc<Notify>,
    original: Original,
    runtime: super::DispatchRuntime,
) -> Router {
    router_with_provider_registry(
        projects,
        feed,
        stage_wake,
        original,
        runtime,
        factory_mastra_api_providers::ProviderRegistryConfig::from_launch_environment(),
    )
}

pub(super) fn router_with_provider_registry(
    projects: ProjectReads,
    feed: Arc<Feed>,
    stage_wake: Arc<Notify>,
    original: Original,
    runtime: super::DispatchRuntime,
    provider_registry: factory_mastra_api_providers::ProviderRegistryConfig,
) -> Router {
    let boards = factory_board_routes::router(original.clone());
    let integration_readiness = Arc::clone(&projects.integrations_readiness);
    let routes = Router::new();
    #[cfg(target_os = "linux")]
    let routes = routes
        .route("/web/github/projects/{id}/commit", integration_readiness.guard("github", post(github_project_reads::git::handle)))
        .route("/web/github/projects/{id}/push", integration_readiness.guard("github", post(github_project_reads::git::handle)))
        .route("/web/github/projects/{id}/pr", integration_readiness.guard("github", post(github_project_reads::git::handle)));
    routes
        .merge(verification::routes())
        .route("/api", any(factory_api_root::handle))
        .route(
            "/api/.well-known/{agent_id}/agent-card.json",
            any(factory_mastra_api_mcp::handle),
        )
        .route("/api/a2a/{agent_id}", any(factory_mastra_api_a2a::handle))
        .route("/api/agents", any(factory_mastra_api_agents::list_agents))
        .route(
            "/api/agents/{agent_id}/model",
            post(factory_mastra_api_stored_agents::models::handle),
        )
        .route(
            "/api/agents/{agent_id}/model/reset",
            post(factory_mastra_api_stored_agents::models::handle),
        )
        .route(
            "/api/agents/{agent_id}/models/reorder",
            post(factory_mastra_api_stored_agents::models::handle),
        )
        .route(
            "/api/agents/{agent_id}/models/{model_config_id}",
            post(factory_mastra_api_stored_agents::models::handle),
        )
        .route(
            "/api/agents/{agent_id}/clone",
            post(factory_mastra_api_stored_agents::clone_agent),
        )
        .route(
            "/api/agents/{agent_id}/threads/{thread_id}/objective",
            any(factory_route_registry::fallback)
                .get(agent_reads::objective)
                .put(agent_objective::handle)
                .patch(agent_objective::handle)
                .delete(agent_objective::handle),
        )
        .route(
            "/api/agents/{agent_id}/suspended-runs",
            get(agent_reads::suspended_runs),
        )
        .route(
            "/browser/{agent_id}/stream",
            get(browser::stream),
        )
        .route(
            "/api/agents/{agent_id}/browser/session",
            get(browser::session),
        )
        .route(
            "/api/agents/{agent_id}/browser/close",
            post(browser::close),
        )
        .route(
            "/api/agents/{agent_id}/browser/stream-ticket",
            post(browser::ticket),
        )
        .route(
            "/api/agents/providers",
            any(factory_mastra_api_agents::list_agent_providers),
        )
        .route(
            "/api/agents/{agent_id}/instructions/enhance",
            any(factory_mastra_api_agents::enhance_instructions),
        )
        .route(
            "/api/agents/{agent_id}",
            any(factory_mastra_api_agents::get_agent),
        )
        .route(
            "/api/agents/{agent_id}/plans/file",
            any(factory_mastra_api_agents::get_agent_plan),
        )
        .route(
            "/api/agents/{agent_id}/speakers",
            any(factory_mastra_api_agent_voice::get_speakers),
        )
        .route(
            "/api/agents/{agent_id}/skills/{skill_name}",
            any(factory_mastra_api_agents::get_agent_skill),
        )
        .route(
            "/api/agents/{agent_id}/tools/{tool_id}",
            any(factory_mastra_api_agents::get_agent_tool),
        )
        .route(
            "/api/agents/{agent_id}/tools/{tool_id}/execute",
            any(factory_mastra_api_agents::execute_agent_tool),
        )
        .route(
            "/api/agents/{agent_id}/voice/listener",
            any(factory_mastra_api_agent_voice::get_listener),
        )
        .route(
            "/api/agents/{agent_id}/voice/speakers",
            any(factory_mastra_api_agent_voice::get_speakers),
        )
        .route(
            "/api/agents/{agent_id}/voice/speak",
            any(factory_mastra_api_agent_voice::speak),
        )
        .route(
            "/api/agents/{agent_id}/speak",
            any(factory_mastra_api_agent_voice::speak),
        )
        .route(
            "/api/agents/{agent_id}/voice/listen",
            any(factory_mastra_api_agent_voice::listen),
        )
        .route(
            "/api/agents/{agent_id}/listen",
            any(factory_mastra_api_agent_voice::listen),
        )
        .route(
            "/api/agents/{agent_id}/generate",
            any(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/generate-legacy",
            post(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/stream-legacy",
            post(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/send-message",
            post(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/signals",
            post(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/queue-message",
            post(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/queue-signal",
            post(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/threads/signals/cancel",
            post(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/threads/abort",
            post(factory_agent_abort::handle),
        )
        .route(
            "/api/agents/{agent_id}/observe",
            post(factory_agent_lifecycle_routes::handle),
        )
        .route(
            "/api/agents/{agent_id}/recover",
            post(factory_agent_lifecycle_routes::handle),
        )
        .route(
            "/api/agents/{agent_id}/runs/{run_id}/abort",
            post(factory_agent_abort::handle),
        )
        .route(
            "/api/agents/{agent_id}/threads/subscribe",
            any(factory_mastra_api_agent_subscribe::handle),
        )
        .route(
            "/api/agents/{agent_id}/stream",
            any(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/stream-until-idle",
            any(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/generate/vnext",
            any(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/stream/vnext",
            any(factory_mastra_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/streamVNext",
            any(factory_mastra_api_agent_generate::gone_stream_vnext),
        )
        .route(
            "/api/agents/{agent_id}/stream/ui",
            any(factory_mastra_api_agent_generate::refused_stream_ui),
        )
        .route(
            "/api/agents/{agent_id}/stream/vnext/ui",
            any(factory_mastra_api_agent_generate::refused_stream_ui),
        )
        .route(
            "/api/agents/{agent_id}/resume-stream",
            any(factory_mastra_api_tool_approval::handle),
        )
        .route(
            "/api/agents/{agent_id}/resume-stream-until-idle",
            any(factory_mastra_api_tool_approval::handle),
        )
        .route(
            "/api/agents/{agent_id}/approve-tool-call",
            any(factory_mastra_api_tool_approval::handle),
        )
        .route(
            "/api/agents/{agent_id}/decline-tool-call",
            any(factory_mastra_api_tool_approval::handle),
        )
        .route(
            "/api/agents/{agent_id}/approve-tool-call-generate",
            any(factory_mastra_api_tool_approval::handle),
        )
        .route(
            "/api/agents/{agent_id}/decline-tool-call-generate",
            any(factory_mastra_api_tool_approval::handle),
        )
        .route(
            "/api/agents/{agent_id}/network",
            any(factory_mastra_api_agent_generate::network::handle),
        )
        .route(
            "/api/agents/{agent_id}/approve-network-tool-call",
            any(factory_mastra_api_tool_approval::handle),
        )
        .route(
            "/api/agents/{agent_id}/decline-network-tool-call",
            any(factory_mastra_api_tool_approval::handle),
        )
        .route(
            "/api/agents/{agent_id}/send-tool-approval",
            any(factory_mastra_api_tool_approval::handle),
        )
        .route(
            "/api/auth/capabilities",
            any(factory_mastra_api_auth::capabilities),
        )
        .route("/api/auth/me", any(factory_mastra_api_auth::current_user))
        .route(
            "/auth/me",
            any(factory_mastra_api_auth::deployer_current_user),
        )
        .route(
            "/auth/github/connect",
            any(factory_mastra_api_auth::github_connect),
        )
        .route(
            "/auth/github/callback",
            any(factory_mastra_api_auth::github_callback),
        )
        .route(
            "/api/background-tasks/stream",
            any(factory_mastra_api_background_tasks::handle),
        )
        .route(
            "/api/channels/platforms",
            any(factory_mastra_api_auth::platforms),
        )
        .route(
            "/api/channels/{platform}/installations",
            any(factory_mastra_api_auth::installations),
        )
        .route("/api/mcp", any(super::builtin_mcp::handle))
        .route(
            "/.well-known/oauth-protected-resource",
            get(super::builtin_mcp::handle),
        )
        .route(
            "/.well-known/oauth-protected-resource/api/mcp",
            get(super::builtin_mcp::handle),
        )
        .route("/api/mcp/builtin", get(factory_mastra_api_mcp::handle))
        .route("/api/mcp/v0/servers", any(factory_mastra_api_mcp::handle))
        .route(
            "/api/mcp/v0/servers/{id}",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tools",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/mcp",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/resources",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/sse",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tools/{tool_id}",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tools/{tool_id}/execute",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/messages",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/resources/read",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events/{event_name}/poll",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events/{event_name}/emit",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events/{event_name}/stream",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks/find",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks/{task_key}/cancel",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks/{task_key}/input",
            any(factory_mastra_api_mcp::handle),
        )
        .route(
            "/api/system/api-schema",
            any(factory_mastra_api_schedules::handle),
        )
        .route(
            "/api/system/packages",
            any(factory_mastra_api_schedules::handle),
        )
        .route("/api/tools", any(factory_mastra_api_agents::list_tools))
        .route(
            "/api/tools/{tool_id}/execute",
            any(factory_mastra_api_agents::execute_tool),
        )
        .route(
            "/api/tools/{tool_id}",
            any(factory_mastra_api_agents::get_tool),
        )
        .route("/__restart-active-workflow-runs", post(factory_mastra_api_workflows::handle))
        .route("/api/workflows", any(factory_mastra_api_workflows::handle))
        .route(
            "/api/workflows/{*path}",
            any(factory_mastra_api_workflows::handle),
        )
        .route(
            "/api/workspaces",
            any(factory_mastra_api_workspaces::handle),
        )
        .route(
            "/api/workspaces/{workspace_id}",
            any(factory_mastra_api_workspaces::handle),
        )
        .route(
            "/api/workspaces/{workspace_id}/{*rest}",
            any(factory_mastra_api_workspaces::handle),
        )
        .route(
            "/api/auth/{*path}",
            any(factory_mastra_api_auth::unconfigured_auth),
        )
        .route(
            "/api/channels/{platform}/connect",
            any(factory_mastra_api_auth::channel_action),
        )
        .route(
            "/api/channels/{platform}/{agent_id}/reconcile",
            any(factory_mastra_api_auth::channel_action),
        )
        .route(
            "/api/channels/{platform}/{agent_id}/disconnect",
            any(factory_mastra_api_auth::channel_action),
        )
        .route("/api/v1/{*path}", any(factory_mastra_api_auth::v1_routes))
        .route(
            "/api/background-tasks",
            any(factory_mastra_api_schedules::handle),
        )
        .route(
            "/api/background-tasks/{*background_task_path}",
            any(factory_mastra_api_schedules::handle),
        )
        .route("/api/schedules", any(factory_mastra_api_schedules::handle))
        .route(
            "/api/schedules/{*schedule_path}",
            any(factory_mastra_api_schedules::handle),
        )
        .route("/health", any(health_or_original))
        .route("/ready", get(readiness))
        .route("/web/config/features", any(features_or_original))
        .route(
            "/web/telemetry/activity",
            any(factory_telemetry_activity::handle),
        )
        .route(
            "/web/config/custom-providers",
            any(factory_catalog_routes::custom_providers).post(factory_custom_providers::save),
        )
        .route(
            "/web/config/custom-providers/{id}",
            any(factory_route_registry::fallback)
                .delete(factory_custom_providers::remove)
                .post(factory_custom_providers::check),
        )
        .route(
            "/web/config/providers/{provider}/oauth/start",
            any(factory_route_registry::fallback).post(factory_oauth_routes::start),
        )
        .route(
            "/web/config/providers/{provider}/oauth/session/{session_id}",
            any(factory_route_registry::fallback).delete(factory_oauth_routes::cancel_session),
        )
        .route(
            "/web/config/providers/{provider}/oauth/complete",
            any(factory_route_registry::fallback).post(factory_oauth_routes::complete),
        )
        .route(
            "/web/config/providers/{provider}/oauth/poll",
            any(factory_route_registry::fallback).post(factory_oauth_routes::poll),
        )
        .route(
            "/web/config/providers/{provider}/oauth",
            any(factory_route_registry::fallback).delete(factory_oauth_routes::delete_oauth),
        )
        .route(
            "/web/config/default-model",
            any(factory_model_preferences::handle),
        )
        .route("/web/config/om", get(factory_om_observe_attachments::get))
        .route(
            "/web/config/om/observe-attachments",
            put(factory_om_observe_attachments::put_observe_attachments),
        )
        .route(
            "/web/config/om/thresholds",
            put(factory_om_observe_attachments::put_thresholds),
        )
        .route(
            "/web/config/om/{role}/model",
            put(factory_om_observe_attachments::put_model),
        )
        .route("/web/config/models", any(factory_models_route::models))
        .route(
            "/web/config/model-packs",
            any(factory_model_preferences::handle),
        )
        .route(
            "/web/config/providers",
            any(factory_provider_listing::providers),
        )
        .route(
            "/web/config/providers/mastra/connect",
            any(factory_web_mastra_gateway::connect),
        )
        .route(
            "/web/config/providers/mastra/credits",
            any(factory_web_mastra_gateway::credits),
        )
        .route(
            "/web/config/providers/{provider}/key",
            any(factory_web_provider_key::handle),
        )
        .route(
            "/web/github/webhook",
            any(factory_route_registry::fallback).post(factory_webhooks::github),
        )
        .route(
            "/web/gitlab/webhook",
            any(factory_route_registry::fallback).post(factory_webhooks::gitlab),
        )
        .route(
            "/web/gitlab/status",
            integration_readiness.guard("gitlab", any(gitlab::handle)),
        )
        .route(
            "/web/gitlab/projects",
            integration_readiness.guard("gitlab", any(gitlab::handle_projects)),
        )
        .route(
            "/web/integrations/platform/connect-tools",
            any(factory_platform_connect::handle),
        )
        .route(
            "/web/integrations/platform/connect-tools/tools",
            any(factory_platform_connect::handle),
        )
        .route(
            "/web/gitlab/projects/registration",
            integration_readiness.guard("gitlab", any(gitlab::handle_registration)),
        )
        .route(
            "/web/gitlab/subscriptions",
            integration_readiness.guard("gitlab", any(gitlab::handle_subscriptions)),
        )
        .route(
            "/web/gitlab/issues/{issue_id}",
            integration_readiness.guard("gitlab", any(gitlab::handle_issue)),
        )
        .route(
            "/web/gitlab/projects/{id}/prs/{number}",
            integration_readiness.guard("gitlab", any(gitlab::handle_merge_request)),
        )
        .route(
            "/api/observability/{*path}",
            any(factory_mastra_api_observability::handle),
        )
        .route("/api/knowledge", any(factory_mastra_api_knowledge::handle))
        .route(
            "/api/knowledge/{*path}",
            any(factory_mastra_api_knowledge::handle),
        )
        .route("/api/logs", any(factory_mastra_api_logs::handle))
        .route("/api/logs/transports", any(factory_mastra_api_logs::handle))
        .route("/api/logs/{run_id}", any(factory_mastra_api_logs::handle))
        .route("/api/datasets", any(factory_mastra_api_datasets::handle))
        .route(
            "/api/datasets/{dataset_id}",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items/{item_id}",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items/batch",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/versions",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items/{item_id}/history",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items/{item_id}/versions/{version}",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments/{experiment_id}",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments/{experiment_id}/results",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/items/{item_id}/purge",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments/{experiment_id}/finalize",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments/{experiment_id}/results/{result_id}",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/experiments/{experiment_id}/items/{item_id}/run",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/generate-items",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/{dataset_id}/compare",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/datasets/cluster-failures",
            any(factory_mastra_api_datasets::handle),
        )
        .route("/api/experiments", any(factory_mastra_api_datasets::handle))
        .route(
            "/api/experiments/review-summary",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/experiments/{experiment_id}",
            any(factory_mastra_api_datasets::handle),
        )
        .route(
            "/api/stored/agents",
            any(factory_mastra_api_stored_agents::handle),
        )
        .route(
            "/api/stored/agents/{*path}",
            any(factory_mastra_api_stored_agents::handle),
        )
        .route(
            "/api/stored/mcp-clients",
            any(factory_mastra_api_stored_extra::handle),
        )
        .route(
            "/api/stored/mcp-clients/{*path}",
            any(factory_mastra_api_stored_extra::handle),
        )
        .route(
            "/api/stored/prompt-blocks",
            any(factory_mastra_api_stored_resources::handle),
        )
        .route(
            "/api/stored/prompt-blocks/{*path}",
            any(factory_mastra_api_stored_resources::handle),
        )
        .route(
            "/api/stored/scorers",
            any(factory_mastra_api_stored_resources::handle),
        )
        .route(
            "/api/stored/scorers/{*path}",
            any(factory_mastra_api_stored_resources::handle),
        )
        .route(
            "/api/stored/skills",
            any(factory_mastra_api_stored_extra::handle),
        )
        .route(
            "/api/stored/skills/{*path}",
            any(factory_mastra_api_stored_extra::handle),
        )
        .route(
            "/api/stored/workflows",
            any(factory_mastra_api_stored_extra::handle),
        )
        .route(
            "/api/stored/workflows/{*path}",
            any(factory_mastra_api_stored_extra::handle),
        )
        .route(
            "/api/stored/workspaces",
            any(factory_mastra_api_stored_extra::handle),
        )
        .route(
            "/api/stored/workspaces/{*path}",
            any(factory_mastra_api_stored_extra::handle),
        )
        .route("/web/fs/list", any(factory_workspace_fs::handle))
        .route("/web/artifacts/list", any(factory_workspace_fs::handle))
        .route(
            "/web/workspace/rendered/list",
            any(factory_workspace_fs::handle),
        )
        .route("/web/workspace/changes", any(factory_workspace_fs::handle))
        .route(
            "/web/workspace/changes/patches",
            any(factory_workspace_fs::handle),
        )
        .route("/web/workspace/tree", any(factory_workspace_fs::handle))
        .route("/web/workspace/files", any(factory_workspace_fs::handle))
        .route("/web/workspace/file", any(factory_workspace_fs::handle))
        .route("/web/codebase/resolve", any(factory_workspace_fs::handle))
        .route("/web/config/versions", any(factory_status_voice::handle))
        .route(
            "/web/config/session-model",
            any(factory_model_preferences::handle),
        )
        .route("/web/linear/status", any(integration_status_or_original))
        .route(
            "/web/github/status",
            integration_readiness.guard("github", any(factory_status_voice::handle)),
        )
        .route(
            "/web/github/repos",
            integration_readiness.guard(
                "github",
                any(factory_route_registry::fallback).get(factory_github_repos::handle),
            ),
        )
        .route(
            "/web/github/pat",
            integration_readiness.guard("github", any(factory_github_pat::handle)),
        )
        .route(
            "/web/github/subscriptions",
            integration_readiness.guard("github", get(github_subscriptions::handle)),
        )
        .route(
            "/web/github/projects/{id}/issues/{number}",
            integration_readiness.guard("github", get(github_project_reads::handle)),
        )
        .route(
            "/web/github/projects/{id}/prs/{number}",
            integration_readiness.guard("github", get(github_project_reads::handle)),
        )
        .route(
            "/web/github/projects/{id}/sessions",
            integration_readiness.guard(
                "github",
                get(factory_source_control_sessions::source_control_sessions)
                    .post(factory_source_control_sessions::create_source_control_session),
            ),
        )
        .route("/web/status", any(factory_status_voice::handle))
        .route("/web/voice/settings", any(factory_status_voice::handle))
        .merge(factory_web_voice::routes())
        .route("/web/jira/status", any(jira_status_or_original))
        .route("/web/channel-accounts", any(integration_status_or_original))
        .route("/web/intake/bindings", any(factory_intake_catalog::handle))
        .route("/web/intake/config", any(factory_intake_catalog::handle))
        .route(
            "/web/intake/label-routes",
            any(factory_intake_catalog::handle),
        )
        .route("/web/intake/sources", any(factory_intake_catalog::handle))
        .route("/web/intake/items", any(factory_intake_catalog::handle))
        .route(
            "/web/agent-controller/{controllerId}/skills/prepare",
            any(factory_agent_skills::prepare),
        )
        .route(
            "/web/agent-controller/{controllerId}/skills/invoke",
            any(factory_agent_skills::invoke),
        )
        .route("/web/factory/skills", any(factory_skill_catalog::handle))
        .route(
            "/web/factory/projects",
            any(projects_or_original).post(factory_project_create::handle),
        )
        .route(
            "/web/factory/projects/{id}",
            any(project_or_original).delete(factory_project_delete::handle),
        )
        .route(
            "/web/factory/projects/{id}/source-control-catalog",
            any(factory_route_registry::fallback).get(source_control_catalog),
        )
        .route(
            "/web/factory/projects/{id}/source-control-connections",
            any(factory_route_registry::fallback)
                .get(source_control_connections_or_original)
                .post(source_control_connection_create),
        )
        .route(
            "/web/factory/projects/{id}/feed-events",
            any(factory_feed_events::handle),
        )
        .route("/web/factory/projects/{id}/audit", any(audit_route))
        .route(
            "/web/factory/projects/{id}/skills",
            any(factory_skill_write_routes::collection),
        )
        .route(
            "/web/factory/projects/{id}/skills/{name}",
            any(factory_skill_write_routes::named),
        )
        .route(
            "/web/factory/projects/{id}/sandbox-envs",
            any(factory_sandbox_env_routes::collection),
        )
        .route(
            "/web/factory/projects/{id}/sandbox-envs/{name}",
            any(factory_sandbox_env_routes::named),
        )
        .merge(boards)
        .merge(factory_project_source_control_routes::router())
        .route(
            "/web/factory/projects/{id}/work-items",
            any(work_items_or_original).post(factory_work_item_create_route::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/activity",
            any(work_items_or_original),
        )
        .route(
            "/web/factory/projects/{id}/work-items/filter-options",
            any(work_items_or_original),
        )
        .route(
            "/web/factory/projects/{id}/work-items/starters",
            any(work_item_starters_or_original),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/session-repository",
            any(factory_session_repository::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/working-pull-request",
            any(factory_work_item_working_pr::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/automation-runs",
            any(factory_automation_runs::handle),
        )
        .route(
            "/web/factory/projects/{id}/work-items/{work_item_id}/transition",
            any(factory_route_registry::fallback).post(factory_work_item_transition::handle),
        )
        .route(
            "/web/factory/projects/{id}/runs/start",
            any(factory_route_registry::fallback).post(factory_manual_run_preflight::handle),
        )
        .route(
            "/web/factory/work-items/{id}",
            any(factory_work_item_patch_route::handle).delete(factory_work_item_delete::handle),
        )
        .route(
            "/web/factory/projects/{id}/session-rows",
            any(session_rows_or_original),
        )
        .route(
            "/web/factory/projects/{id}/session-activity",
            any(session_rows_or_original),
        )
        .route("/web/factory/projects/{id}/decisions", any(decisions_route))
        .route(
            "/web/factory/projects/{id}/decisions/{decision_id}/approve",
            any(factory_decision_actions::handle)
                .layer(Extension(factory_decision_actions::Action::Approve)),
        )
        .route(
            "/web/factory/projects/{id}/decisions/{decision_id}/dismiss",
            any(factory_decision_actions::handle)
                .layer(Extension(factory_decision_actions::Action::Dismiss)),
        )
        .route(
            "/web/factory/projects/{id}/decisions/{decision_id}/retry",
            any(factory_decision_actions::handle)
                .layer(Extension(factory_decision_actions::Action::Retry)),
        )
        .route(
            "/web/factory/projects/{id}/attention",
            any(factory_attention_list::handle),
        )
        .route(
            "/web/factory/projects/{id}/attention/read-all",
            any(factory_attention_bulk::handle),
        )
        .route(
            "/web/factory/projects/{id}/attention/{kind}/{source_id}/{occurrence}/{action}",
            any(factory_attention_receipts::handle),
        )
        .route(
            "/web/factory/projects/{id}/run-queue",
            any(run_queue_or_original),
        )
        .route("/api/scores", any(factory_mastra_api_scores::handle))
        .route(
            "/api/scores/scorers",
            any(factory_mastra_api_scores::handle),
        )
        .route(
            "/api/scores/scorers/{scorer_id}",
            any(factory_mastra_api_scores::handle),
        )
        .route(
            "/api/scores/run/{run_id}",
            any(factory_mastra_api_scores::handle),
        )
        .route(
            "/api/scores/scorer/{scorer_id}",
            any(factory_mastra_api_scores::handle),
        )
        .route(
            "/api/scores/entity/{entity_type}/{entity_id}",
            any(factory_mastra_api_scores::handle),
        )
        .route(
            "/api/agent-controller",
            any(factory_mastra_api_agent_controller::handle),
        )
        .route(
            "/api/memory/threads",
            any(factory_mastra_api_memory::handle),
        )
        .route(
            "/api/memory/threads/{thread_id}",
            any(factory_mastra_api_memory::handle),
        )
        .route(
            "/api/memory/{*path}",
            any(factory_mastra_api_memory::handle),
        )
        .route(
            "/api/agent-controller/{*path}",
            any(factory_mastra_api_agent_controller::handle),
        )
        .route(
            "/web/factory/projects/{id}/sessions",
            any(factory_session_reads_project::handle),
        )
        .route(
            "/web/user-sessions/{session_id}",
            any(user_session_or_original),
        )
        .route(
            "/web/user-sessions/{session_id}/title",
            any(factory_session_title::handle),
        )
        .route(
            "/web/user-sessions/{session_id}/parked-approval",
            any(factory_parked_approval::handle),
        )
        .route(
            "/web/user-sessions/{session_id}/owner",
            any(factory_session_mutations::owner),
        )
        .route(
            "/web/user-sessions/{session_id}/sandbox/recreate",
            any(factory_session_mutations::sandbox_recreate),
        )
        .route(
            "/web/user-sessions/{session_id}/sandbox/start",
            any(factory_session_mutations::sandbox_start),
        )
        .route(
            "/web/user-sessions/{session_id}/visibility",
            any(factory_session_mutations::visibility),
        )
        .route(
            "/web/factory/projects/{id}/intake-routes",
            any(intake_rules_or_original),
        )
        .route(
            "/web/factory/projects/{id}/intake-routes/reorder",
            any(factory_intake_route_reorder::handle),
        )
        .route(
            "/web/factory/projects/{id}/intake-routes/reroute",
            any(factory_intake_order_routes::reroute),
        )
        .route(
            "/web/factory/projects/{id}/intake-routes/{route_id}",
            any(factory_intake_route_edit::handle),
        )
        .route(
            "/web/factory/projects/{id}/intake-order",
            any(factory_intake_order_routes::handle),
        )
        .route(
            "/web/factory/projects/{id}/intake/dry-run",
            any(factory_intake_dry_run::handle),
        )
        .route(
            "/web/factory/projects/{id}/intake/test",
            any(factory_intake_test::handle),
        )
        .route(
            "/web/factory/projects/{id}/intake/not-routed",
            any(factory_intake_history_routes::read),
        )
        .route(
            "/web/factory/projects/{id}/intake/not-routed/{decision_id}/route-again",
            any(factory_intake_route_again::handle),
        )
        .route(
            "/web/factory/projects/{id}/intake/skipped",
            any(factory_intake_history_routes::read),
        )
        .route(
            "/web/factory/projects/{id}/environment",
            any(environment_or_original),
        )
        .route(
            "/web/factory/projects/{id}/environment/build",
            any(factory_route_registry::fallback).post(local_build_unavailable_or_original),
        )
        .route(
            "/web/factory/projects/{id}/environment/builds",
            any(factory_route_registry::fallback).get(local_build_unavailable_or_original),
        )
        .route(
            "/web/factory/projects/{id}/environment/builds/{build_id}",
            any(factory_route_registry::fallback).get(local_build_unavailable_or_original),
        )
        .route(
            "/web/factory/projects/{id}/health/thresholds",
            any(thresholds_or_original),
        )
        .route("/web/factory/projects/{id}/metrics", any(metrics_route))
        .route("/api/vectors", get(factory_mastra_api_vector::vectors))
        .route(
            "/api/vector/{vector_name}/create-index",
            post(factory_mastra_api_vector::vector_post),
        )
        .route(
            "/api/vector/{vector_name}/upsert",
            post(factory_mastra_api_vector::vector_post),
        )
        .route(
            "/api/vector/{vector_name}/query",
            post(factory_mastra_api_vector::vector_post),
        )
        .route(
            "/api/vector/{vector_name}/indexes",
            get(factory_mastra_api_vector::indexes),
        )
        .route(
            "/api/vector/{vector_name}/indexes/{index_name}",
            get(factory_mastra_api_vector::describe)
                .delete(factory_mastra_api_vector::delete_index),
        )
        .route(
            "/api/agent-builder",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/runs",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/runs/{run_id}",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/create-run",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/stream",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/stream-legacy",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/start-async",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/start",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/observe",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/observe-stream-legacy",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/resume-async",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/resume-no-wait",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/resume",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/resume-stream",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/agent-builder/{action_id}/runs/{run_id}/cancel",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/editor/builder/settings",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/editor/workflow-builder/settings",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/editor/workflow-builder/stream",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/editor/builder/models/available",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/editor/builder/infrastructure",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/editor/builder/registries",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/editor/builder/registries/{registry_id}/search",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/editor/builder/registries/{registry_id}/popular",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/editor/builder/registries/{registry_id}/preview",
            any(factory_mastra_api_builder::handle),
        )
        .route(
            "/api/editor/builder/registries/{registry_id}/install",
            any(factory_mastra_api_builder::handle),
        )
        .route("/api/embedders", any(factory_mastra_api_providers::handle))
        .route("/api/processors", any(factory_mastra_api_providers::handle))
        .route(
            "/api/processors/{processor_id}/execute",
            any(factory_mastra_api_providers::handle),
        )
        .route(
            "/api/processors/{processor_id}",
            any(factory_mastra_api_providers::handle),
        )
        .route(
            "/api/processor-providers",
            any(factory_mastra_api_providers::handle),
        )
        .route(
            "/api/processor-providers/{*rest}",
            any(factory_mastra_api_providers::handle),
        )
        .route(
            "/api/tool-providers",
            any(factory_mastra_api_providers::handle),
        )
        .route(
            "/api/tool-providers/{*rest}",
            any(factory_mastra_api_providers::handle),
        )
        .route(
            "/web/source-control/projects/{id}/settings",
            any(factory_route_registry::fallback)
                .get(source_control_settings_or_original)
                .post(source_control_settings_write_or_original),
        )
        .route(
            "/web/source-control/projects/{id}/sessions",
            any(factory_route_registry::fallback)
                .get(factory_source_control_sessions::source_control_sessions)
                .post(factory_source_control_sessions::create_source_control_session),
        )
        .layer(Extension(Arc::new(
            factory_model_preferences::Readiness::default(),
        )))
        .layer(Extension(Arc::new(
            factory_mastra_api_stored_agents::Readiness::default(),
        )))
        .layer(Extension(Arc::new(
            factory_mastra_api_stored_agents::models::Selections::default(),
        )))
        .layer(Extension(Arc::new(
            factory_mastra_api_stored_resources::Readiness::default(),
        )))
        .layer(Extension(Arc::new(
            factory_mastra_api_stored_extra::Readiness::default(),
        )))
        .layer(Extension(Arc::new(factory_board_cursors::Cache::default())))
        .layer(Extension(provider_registry))
        .layer(Extension(runtime.registry))
        .layer(Extension(runtime.turns))
        .layer(Extension(runtime.live_runs))
        .layer(Extension(feed))
        .layer(Extension(stage_wake))
        .layer(middleware::from_fn_with_state(
            original.clone(),
            native_route_registry_guard,
        ))
        .fallback(factory_route_registry::fallback)
        .layer(Extension(projects))
        .layer(from_fn(request_gate))
        .with_state(original)
}
