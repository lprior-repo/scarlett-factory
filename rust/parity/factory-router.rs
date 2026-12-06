//! Router used only by the disposable Rust Anything HTTP experiment.

use std::sync::Arc;

use axum::Extension;
use axum::body::{HttpBody, to_bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use axum::{
    Router,
    routing::{any, post},
};
use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Notify;

use super::*;
#[path = "factory-telemetry-activity.rs"]
mod factory_telemetry_activity;

async fn projects_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    // The native slice is restricted to the local single user from Scarlett's auth config.
    // Delegate requests with other authorities or Origin handling to the original service.
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    match factory_projects::list(&storage.pool, "local", storage.integrations).await {
        Ok(body) => native_json(StatusCode::OK, body, request.headers()),
        Err(error) => {
            eprintln!("Native projects storage error: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn project_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() == Method::PATCH && local_mutation_request(&request) {
        let Ok(Path(id)) = path else {
            return original::proxy(State(original), request).await;
        };
        return patch_project(&storage.pool, &id, request).await;
    }
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(id)) = path else {
        return original::proxy(State(original), request).await;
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
            original::proxy(State(original), request).await
        }
    }
}
async fn health_or_original(State(original): State<Original>, request: Request) -> Response {
    match *request.method() {
        Method::GET => factory_health::get(request.headers()),
        Method::OPTIONS => factory_health::options(request.headers()),
        _ => original::proxy(State(original), request).await,
    }
}
async fn source_control_connections_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project_id)) = path else {
        return original::proxy(State(original), request).await;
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
            original::proxy(State(original), request).await
        }
    }
}

async fn source_control_settings_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(repository_id)) = path else {
        return original::proxy(State(original), request).await;
    };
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
            original::proxy(State(original), request).await
        }
    }
}

async fn source_control_settings_write_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(repository_id)) = path else {
        return original::proxy(State(original), request).await;
    };
    factory_source_control_settings_write_route::handle(original, storage, &repository_id, request)
        .await
}

async fn patch_project(pool: &PgPool, id: &str, request: Request) -> Response {
    use factory_project_patch::ProjectPatch;

    const BODY_LIMIT: usize = 4_718_592;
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
            // A connection failure at COMMIT can leave the database updated. Never retry
            // a write through the original once the native handler has taken ownership.
            eprintln!("Native project update failed: {error}");
            invalid(StatusCode::INTERNAL_SERVER_ERROR, "Internal server error")
        }
    }
}

async fn environment_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_environment::Read;

    let patch = request.method() == Method::PATCH;
    if !(patch && local_mutation_request(&request)
        || request.method() == Method::GET && plain_loopback_request(&request))
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(id)) = path else {
        return original::proxy(State(original), request).await;
    };
    if patch {
        return factory_environment_patch_route::handle(original, storage, &id, request).await;
    }
    match factory_environment::get(&storage.pool, "local", &id, storage.integrations).await {
        Ok(Read::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Read::NotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Ok(Read::UseOriginal) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native environment fallback: {error}");
            original::proxy(State(original), request).await
        }
    }
}

#[derive(serde::Deserialize)]
struct BuildProjectPath {
    id: String,
}

async fn local_build_unavailable_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<BuildProjectPath>, PathRejection>,
    request: Request,
) -> Response {
    if !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(BuildProjectPath { id })) = path else {
        return original::proxy(State(original), request).await;
    };
    match factory_build_history::read(&storage.pool, "local", &id).await {
        Ok(read) => native_json(StatusCode::NOT_FOUND, read.body(), request.headers()),
        Err(error) => {
            eprintln!("Native local build lookup fallback: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn audit_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_audit_read::Read;

    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let (Ok(Path(id)), Some(query)) = (path, query_pairs(&request)) else {
        return original::proxy(State(original), request).await;
    };
    let pairs = query
        .iter()
        .map(|(key, value)| (key.as_ref(), value.as_ref()));
    match factory_audit_read::get(&storage.pool, &id, "local", pairs).await {
        Ok(Read::Reply { status, body }) => native_json(status, body, request.headers()),
        Ok(Read::UseOriginal) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native audit fallback: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn work_items_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(cache): Extension<Arc<factory_board_cursors::Cache>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_work_item_reads::{WorkItemRead, WorkItemReadError};

    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let (Ok(Path(id)), Some(query)) = (path, query_pairs(&request)) else {
        return original::proxy(State(original), request).await;
    };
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
            Ok(response) => return response,
            Err(error) => eprintln!("Native work item snapshot fallback: {error}"),
        },
        Ok(WorkItemRead::Hashed(body)) => {
            match factory_http_snapshot::hashed_plain(body, request.headers()) {
                Ok(response) => return response,
                Err(error) => eprintln!("Native work item activity fallback: {error}"),
            }
        }
        Ok(WorkItemRead::Delta(body)) => {
            match factory_http_snapshot::send_delta(&body, request.headers()) {
                Ok(response) => return response,
                Err(error) => eprintln!("Native board delta fallback: {error}"),
            }
        }
        Ok(WorkItemRead::ProjectNotFound) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": "Project not found"}),
                request.headers(),
            );
        }
        Ok(WorkItemRead::InvalidQuery(error)) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": error}),
                request.headers(),
            );
        }
        Ok(WorkItemRead::Delegate) => {}
        Err(error @ WorkItemReadError::MissingWorkItem { .. }) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": error.to_string()}),
                request.headers(),
            );
        }
        Err(error) => eprintln!("Native work item lookup fallback: {error}"),
    }
    original::proxy(State(original), request).await
}

async fn work_item_starters_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_work_item_starters::Read;

    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(id)) = path else {
        return original::proxy(State(original), request).await;
    };
    match factory_work_item_starters::read(&storage.pool, "local", &id).await {
        Ok(Read::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Read::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        ),
        Ok(Read::Delegate) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native work item starters fallback: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn session_rows_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_session_rows::Read;

    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let (Some(integrations), Ok(Path(id))) = (storage.cold_session_integrations, path) else {
        return original::proxy(State(original), request).await;
    };
    let snapshot = if request.uri().path().ends_with("/session-activity") {
        factory_session_rows::activity(&storage.pool, &id, integrations).await
    } else {
        let Some(query) = query_pairs(&request) else {
            return original::proxy(State(original), request).await;
        };
        factory_session_rows::get(&storage.pool, &id, &query, integrations).await
    };
    let headers = request.headers();
    match snapshot {
        Ok(Read::Native(body)) => match factory_http_snapshot::hashed(body, headers) {
            Ok(response) => return response,
            Err(error) => eprintln!("Native session rows snapshot fallback: {error}"),
        },
        Ok(Read::ProjectNotFound) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": "Project not found"}),
                headers,
            );
        }
        Ok(Read::InvalidQuery) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_session_rows_query"}),
                headers,
            );
        }
        Ok(Read::Delegate) => {}
        Err(error) => eprintln!("Native session rows fallback: {error}"),
    }
    original::proxy(State(original), request).await
}

#[derive(serde::Deserialize)]
struct TranscriptPath {
    session_id: String,
    thread_id: String,
}

async fn transcript_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<TranscriptPath>, PathRejection>,
    request: Request,
) -> Response {
    use factory_session_reads::Read;

    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let (Some(integrations), Ok(Path(path)), Some(query)) = (
        storage.cold_session_integrations,
        path,
        query_pairs(&request),
    ) else {
        return original::proxy(State(original), request).await;
    };
    let pairs = query
        .iter()
        .map(|(key, value)| (key.as_ref(), value.as_ref()));
    match factory_session_reads::get(
        &storage.pool,
        &path.session_id,
        &path.thread_id,
        pairs,
        integrations,
    )
    .await
    {
        Ok(Read::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Read::Denied) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Session not found"}),
            request.headers(),
        ),
        Ok(Read::UseOriginal) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native transcript fallback: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn thresholds_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(id)) = path else {
        return original::proxy(State(original), request).await;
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
            original::proxy(State(original), request).await
        }
    }
}

async fn decisions_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_decision_list::Read;

    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let (Ok(Path(id)), Some(query)) = (path, query_pairs(&request)) else {
        return original::proxy(State(original), request).await;
    };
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
        Ok(Read::NeedsMigration) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native decision list read error: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn run_queue_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET
        || !storage.cold_run_queue
        || !plain_loopback_request(&request)
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(id)) = path else {
        return original::proxy(State(original), request).await;
    };
    // The isolated runner prevents dispatch from acquiring its fixture rows. No run
    // holds a slot on that process; other servers' live leases are still visible.
    let slots = factory_run_queue::Slots {
        automated: factory_run_queue::SlotUsage { in_use: 0, cap: 8 },
        interactive: factory_run_queue::SlotUsage { in_use: 0, cap: 2 },
    };
    match factory_run_queue::read(&storage.pool, "local", &id, Some(slots)).await {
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
        }) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "error": "internal_error",
                "message": format!(
                    "Board item {board_id} has no work item {work_item_id}."
                ),
            }),
            request.headers(),
        ),
        Ok(factory_run_queue::Read::NeedsMigration) => {
            original::proxy(State(original), request).await
        }
        Err(error) => {
            eprintln!("Native run queue storage error: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn metrics_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_metrics_route::Overview;

    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(id)) = path else {
        return original::proxy(State(original), request).await;
    };
    match factory_metrics_route::get(&storage.pool, "local", &id, request.uri().query()).await {
        Ok(Overview::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Overview::NotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            request.headers(),
        ),
        Ok(Overview::UseOriginal) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native metrics fallback: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn intake_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let result = if request.uri().path() == "/web/intake/bindings" {
        factory_intake_bindings::get(&storage.pool, "local")
            .await
            .map(|body| body.map(|body| native_raw_json(StatusCode::OK, body, request.headers())))
    } else {
        match factory_intake_bindings::schema_ready(&storage.pool).await {
            Ok(ready) => factory_intake_config::get_config(
                &storage.pool,
                "local",
                storage.integrations,
                ready,
            )
            .await
            .map(|config| {
                config.map(|config| {
                    native_json(
                        StatusCode::OK,
                        json!({ "config": config }),
                        request.headers(),
                    )
                })
            }),
            Err(error) => Err(error),
        }
    };
    match result {
        Ok(Some(response)) => response,
        Ok(None) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native intake fallback: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn intake_rules_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    use factory_intake_rules::IntakeRouteList;

    if request.method() == Method::POST {
        return factory_intake_route_edit::create(
            State(original),
            Extension(storage),
            path,
            request,
        )
        .await;
    }
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(id)) = path else {
        return original::proxy(State(original), request).await;
    };
    let Some(query) = query_bytes(&request) else {
        return original::proxy(State(original), request).await;
    };
    let board_key =
        form_urlencoded::parse(query).find_map(|(key, value)| (key == "boardKey").then_some(value));
    if board_key
        .as_ref()
        .is_some_and(|key| key.contains('\u{fffd}'))
    {
        return original::proxy(State(original), request).await;
    }
    let (status, body) = match factory_intake_rules::list_intake_routes(
        &storage.pool,
        "local",
        &id,
        board_key.as_deref(),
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
        Ok(IntakeRouteList::Delegate) => return original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native intake rules fallback: {error}");
            return original::proxy(State(original), request).await;
        }
    };
    native_json(status, body, request.headers())
}

async fn features_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() == Method::GET
        && plain_loopback_request(&request)
        && let Some(configuration) = &storage.mcp_configuration
        && configuration.dotenv.still_absent().await
    {
        factory_features::get(request.headers(), configuration.mcp_enabled)
    } else {
        original::proxy(State(original), request).await
    }
}

async fn integration_status_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if storage.absent_integration_status
        && request.method() == Method::GET
        && plain_loopback_request(&request)
        && let Some(body) = factory_disabled_integrations::body(request.uri().path())
    {
        return native_raw_json(StatusCode::OK, body, request.headers());
    }
    original::proxy(State(original), request).await
}

pub fn router(
    projects: ProjectReads,
    feed: Arc<Feed>,
    stage_wake: Arc<Notify>,
    original: Original,
) -> Router {
    let boards = factory_board_routes::router(original.clone());
    // MethodRouter's per-method fallback adds Allow even to proxied error responses.
    // GET implicitly handles HEAD in Axum; explicitly leave HEAD on the comparison path.
    Router::new()
        .route("/health", any(health_or_original))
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
            any(factory_web_not_found::handle)
                .delete(factory_custom_providers::remove)
                .post(factory_custom_providers::check),
        )
        .route(
            "/web/config/default-model",
            any(factory_model_preferences::handle),
        )
        .route("/web/config/models", any(factory_models_route::models))
        .route(
            "/web/config/model-packs",
            any(factory_model_preferences::handle),
        )
        .route(
            "/web/config/providers",
            any(factory_model_catalog::provider_inventory),
        )
        .route("/web/github/webhook", post(factory_webhooks::github))
        .route("/web/gitlab/webhook", post(factory_webhooks::gitlab))
        .route("/web/gitlab/status", any(gitlab::handle))
        .route("/web/gitlab/projects", any(gitlab::handle_projects))
        .route(
            "/web/gitlab/projects/registration",
            any(gitlab::handle_registration),
        )
        .route(
            "/web/gitlab/subscriptions",
            any(gitlab::handle_subscriptions),
        )
        .route("/web/gitlab/issues/{issue_id}", any(gitlab::handle_issue))
        .route(
            "/web/gitlab/projects/{id}/prs/{number}",
            any(gitlab::handle_merge_request),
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
        .route("/web/github/status", any(factory_status_voice::handle))
        .route("/web/status", any(factory_status_voice::handle))
        .route("/web/voice/settings", any(factory_status_voice::handle))
        .route("/web/jira/status", any(integration_status_or_original))
        .route("/web/channel-accounts", any(integration_status_or_original))
        .route("/web/intake/bindings", any(intake_or_original))
        .route("/web/intake/config", any(intake_or_original))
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
            "/web/factory/projects/{id}/source-control-connections",
            any(original::proxy).get(source_control_connections_or_original),
        )
        .route(
            "/web/factory/projects/{id}/feed-events",
            any(factory_feed_events::handle),
        )
        .route("/web/factory/projects/{id}/audit", any(audit_or_original))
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
            any(original::proxy).post(factory_work_item_transition::handle),
        )
        .route(
            "/web/factory/projects/{id}/runs/start",
            any(original::proxy).post(factory_manual_run_preflight::handle),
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
        .route(
            "/web/factory/projects/{id}/decisions",
            any(decisions_or_original),
        )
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
        .route(
            "/api/agent-controller/code/sessions/{session_id}/threads/{thread_id}/messages",
            any(transcript_or_original),
        )
        .route(
            "/web/factory/projects/{id}/sessions",
            any(factory_session_reads_project::handle),
        )
        .route(
            "/web/user-sessions/{session_id}",
            any(factory_session_reads_project::user_session_handle),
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
            "/web/user-sessions/{session_id}",
            any(factory_session_mutations::delete),
        )
        .route(
            "/web/user-sessions/{session_id}/owner",
            any(factory_session_mutations::owner),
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
            any(original::proxy).post(local_build_unavailable_or_original),
        )
        .route(
            "/web/factory/projects/{id}/environment/builds",
            any(original::proxy)
                .get(local_build_unavailable_or_original)
                .head(original::proxy),
        )
        .route(
            "/web/factory/projects/{id}/environment/builds/{build_id}",
            any(original::proxy)
                .get(local_build_unavailable_or_original)
                .head(original::proxy),
        )
        .route(
            "/web/factory/projects/{id}/health/thresholds",
            any(thresholds_or_original),
        )
        .route(
            "/web/factory/projects/{id}/metrics",
            any(metrics_or_original),
        )
        .route(
            "/web/source-control/projects/{id}/settings",
            any(original::proxy)
                .get(source_control_settings_or_original)
                .post(source_control_settings_write_or_original),
        )
        .fallback(factory_web_not_found::handle)
        .layer(Extension(Arc::new(
            factory_model_preferences::Readiness::default(),
        )))
        .layer(Extension(Arc::new(factory_board_cursors::Cache::default())))
        .layer(Extension(feed))
        .layer(Extension(stage_wake))
        .layer(Extension(projects))
        .with_state(original)
}
