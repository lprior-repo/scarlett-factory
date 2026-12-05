//! Router used only by the disposable Rust Anything HTTP experiment.

#![forbid(unsafe_code)]

mod factory_attention_bulk;
mod factory_attention_cursor;
mod factory_attention_list;
mod factory_attention_page;
mod factory_attention_query;
mod factory_attention_receipts;
mod factory_audit_read;
mod factory_audit_write;
mod factory_automation_ingress;
mod factory_automation_runs;
mod factory_board_create;
mod factory_board_cursors;
mod factory_board_delete;
mod factory_board_phase_related;
mod factory_board_phases;
mod factory_board_reads;
mod factory_board_replace;
mod factory_boards;
mod factory_build_history;
mod factory_card_activity_read;
mod factory_card_decisions;
mod factory_card_search;
mod factory_decision_actions;
mod factory_decision_attention;
mod factory_decision_attention_sql;
mod factory_decision_list;
mod factory_decision_query;
mod factory_decision_retry;
mod factory_disabled_integrations;
mod factory_environment;
mod factory_environment_patch_input;
mod factory_environment_patch_repositories;
mod factory_environment_patch_route;
mod factory_features;
mod factory_feed_events;
mod factory_filter_options;
mod factory_health;
mod factory_http_snapshot;
mod factory_intake_bindings;
mod factory_intake_board_compile;
mod factory_intake_board_migrations;
mod factory_intake_bootstrap;
mod factory_intake_config;
mod factory_intake_dry_run;
mod factory_intake_dry_sample;
mod factory_intake_history;
mod factory_intake_history_routes;
mod factory_intake_order_compare;
mod factory_intake_order_input;
mod factory_intake_order_routes;
mod factory_intake_order_store;
mod factory_intake_registry;
mod factory_intake_reroute_store;
mod factory_intake_route_again;
mod factory_intake_route_edit;
mod factory_intake_route_edit_input;
mod factory_intake_route_reorder;
mod factory_intake_rules;
mod factory_intake_sample;
mod factory_intake_test;
mod factory_intake_test_history;
mod factory_intake_test_item;
mod factory_intake_test_move;
mod factory_js_text;
mod factory_manual_run_preflight;
mod factory_metrics;
mod factory_metrics_route;
mod factory_metrics_storage;
mod factory_project_create;
mod factory_project_delete;
mod factory_project_patch;
mod factory_projects;
mod factory_queue_health;
mod factory_route_dispatch_supervisor;
mod factory_run_queue;
mod factory_run_review_scope;
mod factory_sandbox_env_input;
mod factory_sandbox_env_read;
mod factory_sandbox_env_routes;
mod factory_sandbox_env_store;
mod factory_session_cards;
mod factory_session_reads;
mod factory_session_repository;
mod factory_session_rows;
mod factory_session_title;
mod factory_session_title_threads;
mod factory_skill_catalog;
mod factory_skill_originals;
mod factory_skill_overrides_read;
mod factory_skill_overrides_write;
mod factory_skill_write_routes;
mod factory_skill_write_validation;
mod factory_skill_yaml;
mod factory_stage_message;
mod factory_starter_counts;
mod factory_work_item_create_route;
mod factory_work_item_create_source;
mod factory_work_item_create_store;
mod factory_work_item_delete;
mod factory_work_item_delete_store;
mod factory_work_item_parent;
mod factory_work_item_patch_input;
mod factory_work_item_patch_route;
mod factory_work_item_patch_source;
mod factory_work_item_patch_store;
mod factory_work_item_reads;
mod factory_work_item_starters;
mod factory_work_item_transition;
mod factory_work_item_transition_store;
mod factory_work_item_wire;
mod factory_work_item_working_pr;

use std::borrow::Cow;
use std::sync::Arc;

use axum::Extension;
use axum::body::{HttpBody, to_bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::uri::Authority;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing::any};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::Notify;

use crate::original::{self, Original};
pub(crate) use factory_feed_events::Feed;
pub(crate) use factory_health::add_cors;
pub(crate) use factory_sandbox_env_input::SecretKey as SandboxEnvKey;
pub(crate) use factory_stage_message::run as run_stage_messages;

async fn health_or_original(State(original): State<Original>, request: Request) -> Response {
    match *request.method() {
        Method::GET => factory_health::get(request.headers()),
        Method::OPTIONS => factory_health::options(request.headers()),
        _ => original::proxy(State(original), request).await,
    }
}

#[derive(Clone)]
pub struct ProjectReads {
    pub pool: PgPool,
    pub integrations: &'static [&'static str],
    pub native_features: bool,
    pub absent_integration_status: bool,
    pub cold_session_integrations: Option<&'static [&'static str]>,
    pub cold_board_deletes: bool,
    pub cold_run_queue: bool,
    pub sandbox_env_key: Option<SandboxEnvKey>,
    pub cold_sandbox_env_writes: bool,
}

fn local_auth_host(request: &Request) -> bool {
    // Explicit credentials let the original auth gate select or reject an organization.
    if request.uri().authority().is_some() || request.headers().contains_key(header::AUTHORIZATION)
    {
        return false;
    }
    let mut hosts = request.headers().get_all(header::HOST).iter();
    let Some(host) = hosts
        .next()
        .and_then(|host| Authority::try_from(host.as_bytes()).ok())
    else {
        return false;
    };
    hosts.next().is_none()
        && (host.host() == "127.0.0.1" || host.host().eq_ignore_ascii_case("localhost"))
}

fn plain_loopback_request(request: &Request) -> bool {
    !request.headers().contains_key(header::ORIGIN) && local_auth_host(request)
}

fn local_mutation_request(request: &Request) -> bool {
    if !local_auth_host(request) {
        return false;
    }
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    origins.next().is_none_or(|origin| {
        origins.next().is_none()
            && origin
                .to_str()
                .ok()
                .and_then(|url| reqwest::Url::parse(url).ok())
                .is_some_and(|url| matches!(url.host_str(), Some("localhost" | "127.0.0.1")))
    })
}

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

fn native_json(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    let mut response = (status, axum::Json(body)).into_response();
    factory_health::add_cors(headers, response.headers_mut());
    response
}

fn native_raw_json(
    status: StatusCode,
    body: impl Into<axum::body::Body>,
    headers: &HeaderMap,
) -> Response {
    let body = body.into();
    let mut response = (status, [(header::CONTENT_TYPE, "application/json")], body).into_response();
    factory_health::add_cors(headers, response.headers_mut());
    response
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

fn query_bytes(request: &Request) -> Option<&[u8]> {
    let query = request.uri().query().unwrap_or_default().as_bytes();
    (!query.iter().enumerate().any(|(i, byte)| {
        *byte == b'%'
            && !query
                .get(i + 1..i + 3)
                .is_some_and(|bytes| bytes.iter().all(u8::is_ascii_hexdigit))
    }))
    .then_some(query)
}

type QueryPairs<'a> = Vec<(Cow<'a, str>, Cow<'a, str>)>;

fn query_pairs(request: &Request) -> Option<QueryPairs<'_>> {
    form_urlencoded::parse(query_bytes(request)?)
        .map(|(key, value)| {
            (!key.contains('\u{fffd}') && !value.contains('\u{fffd}')).then_some((key, value))
        })
        .collect()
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

#[derive(serde::Deserialize)]
struct BoardPath {
    id: String,
    board_key: Option<String>,
}

async fn boards_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<BoardPath>, PathRejection>,
    request: Request,
) -> Response {
    if (storage.cold_board_deletes
        || (storage.native_features && matches!(original, Original::Disabled)))
        && request.method() == Method::DELETE
        && local_mutation_request(&request)
    {
        let Ok(Path(BoardPath {
            id,
            board_key: Some(key),
        })) = path
        else {
            return original::proxy(State(original), request).await;
        };
        return factory_board_delete::handle(&storage.pool, &id, &key, original, request).await;
    }
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(BoardPath { id, board_key })) = path else {
        return original::proxy(State(original), request).await;
    };
    use factory_board_reads::BoardRead;
    match factory_board_reads::get(&storage.pool, "local", &id, board_key.as_deref()).await {
        Ok(BoardRead::Native(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(BoardRead::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        ),
        Ok(BoardRead::BoardNotFound(body)) => {
            native_json(StatusCode::NOT_FOUND, body, request.headers())
        }
        Ok(BoardRead::Delegate(_)) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native board read fallback: {error}");
            original::proxy(State(original), request).await
        }
    }
}

async fn board_phases_or_original(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<BoardPath>, PathRejection>,
    request: Request,
) -> Response {
    use factory_board_phases::BoardPhasesRead as Read;

    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let (
        Ok(Path(BoardPath {
            id,
            board_key: Some(key),
        })),
        Some(query),
    ) = (path, query_pairs(&request))
    else {
        return original::proxy(State(original), request).await;
    };
    let headers = request.headers();
    match factory_board_phases::get(&storage.pool, "local", &id, &key, "local", &query, headers)
        .await
    {
        Ok(Read::Native(response)) => response,
        Ok(Read::ProjectNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found"}),
            headers,
        ),
        Ok(Read::BoardNotFound) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"board_not_found"}),
            headers,
        ),
        Ok(Read::InvalidQuery) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_phases_query"}),
            headers,
        ),
        Ok(Read::Delegate) => original::proxy(State(original), request).await,
        Err(error) => {
            eprintln!("Native board phases fallback: {error}");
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
    use factory_work_item_reads::WorkItemRead;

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
    if storage.native_features
        && request.method() == Method::GET
        && plain_loopback_request(&request)
    {
        factory_features::get(request.headers())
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
) -> Router<Original> {
    // MethodRouter's per-method fallback adds Allow even to proxied error responses.
    Router::new()
        .route("/health", any(health_or_original))
        .route("/web/config/features", any(features_or_original))
        .route("/web/linear/status", any(integration_status_or_original))
        .route("/web/jira/status", any(integration_status_or_original))
        .route("/web/channel-accounts", any(integration_status_or_original))
        .route("/web/intake/bindings", any(intake_or_original))
        .route("/web/intake/config", any(intake_or_original))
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
        .route(
            "/web/factory/projects/{id}/boards",
            any(boards_or_original).post(factory_board_create::handle),
        )
        .route(
            "/web/factory/projects/{id}/boards/{board_key}",
            any(boards_or_original).patch(factory_board_replace::handle),
        )
        .route(
            "/web/factory/projects/{id}/boards/{board_key}/reset",
            any(original::proxy).post(factory_board_replace::handle),
        )
        .route(
            "/web/factory/projects/{id}/boards/{board_key}/phases",
            any(board_phases_or_original),
        )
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
            "/web/user-sessions/{session_id}/title",
            any(factory_session_title::handle),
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
        .layer(Extension(Arc::new(factory_board_cursors::Cache::default())))
        .layer(Extension(feed))
        .layer(Extension(stage_wake))
        .layer(Extension(projects))
        .fallback(original::proxy)
}
