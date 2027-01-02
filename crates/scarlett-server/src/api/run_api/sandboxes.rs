use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use super::run_api::artifacts::ports::RunId;
use crate::units::contract::{
    ApiError as ParityApiError, ApiPrincipal as Principal, ProjectScope, RequestId,
};

const DEFAULT_VNC_PORT: u16 = 6080;
const DEFAULT_VNC_TTL_SECS: u64 = 3600;
const VNC_VIEWER_PATH: &str = "/vnc.html";

include!("sandboxes-models.rs");

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub detail: String,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
        }
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, detail)
    }

    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Authentication required.")
    }

    pub fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, "Access denied.")
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        ParityApiError::new(self.status, self.detail).encode_run_api(Some(RequestId::new()))
    }
}

fn parse_run_id_path(id: &str) -> Result<RunId, ApiError> {
    RunId::parse(id).map_err(|_| ApiError::bad_request("Invalid run ID."))
}

fn extractor_error(status: StatusCode, detail: String) -> Response {
    ApiError::new(status, detail).into_response()
}

fn json_error(rejection: JsonRejection) -> Response {
    extractor_error(StatusCode::BAD_REQUEST, rejection.body_text())
}

fn query_error(rejection: QueryRejection) -> Response {
    extractor_error(StatusCode::BAD_REQUEST, rejection.body_text())
}

async fn load_record(
    state: &SandboxPorts,
    scope: &ProjectScope,
    run_id: RunId,
) -> Result<RunSandboxInstance, ApiError> {
    let projection = state
        .runs
        .load_projection(scope, run_id)
        .await
        .map_err(|err| match err {
            PortError::RunNotFound => ApiError::not_found("Run not found."),
            PortError::SandboxNotCreated => ApiError::not_found("Run sandbox was not created."),
            PortError::NotConnected(detail) => ApiError::new(StatusCode::NOT_IMPLEMENTED, detail),
            other => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, other.to_string()),
        })?;
    projection
        .sandbox
        .ok_or_else(|| ApiError::not_found("Run sandbox was not created."))
}

async fn reconnect(
    state: &SandboxPorts,
    scope: &ProjectScope,
    run_id: RunId,
    record: &RunSandboxInstance,
) -> Result<Arc<dyn SandboxHandle>, ApiError> {
    let sandbox = state
        .providers
        .attach(scope, run_id, record)
        .await
        .map_err(|err| match err {
            PortError::SecretStore => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "secret store operation failed",
            ),
            PortError::NotConnected(detail) => ApiError::new(StatusCode::NOT_IMPLEMENTED, detail),
            other => ApiError::new(StatusCode::CONFLICT, other.to_string()),
        })?;
    sandbox
        .reconnect()
        .await
        .map_err(|err| ApiError::new(StatusCode::CONFLICT, err.to_string()))?;
    Ok(sandbox)
}

#[derive(Deserialize)]
struct PreviewUrlRequest {
    port: i64,
    expires_in_secs: std::num::NonZeroU64,
    #[serde(default)]
    signed: bool,
}

async fn generate_preview_url(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
    request: Result<Json<PreviewUrlRequest>, JsonRejection>,
) -> Response {
    let Json(request) = match request {
        Ok(request) => request,
        Err(rejection) => return json_error(rejection),
    };
    let run_id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let Ok(port) = u16::try_from(request.port) else {
        return ApiError::bad_request("Port must fit in a u16.").into_response();
    };
    if i32::try_from(request.expires_in_secs.get()).is_err() {
        return ApiError::bad_request("Preview expiry exceeds supported range.").into_response();
    }
    let record = match load_record(&state, &scope, run_id).await {
        Ok(record) => record,
        Err(err) => return err.into_response(),
    };
    let sandbox = match reconnect(&state, &scope, run_id, &record).await {
        Ok(sandbox) => sandbox,
        Err(err) => return err.into_response(),
    };
    if !sandbox.supports_preview() {
        return ApiError::new(
            StatusCode::CONFLICT,
            "Sandbox provider does not support preview URLs.",
        )
        .into_response();
    }
    let ttl = Duration::from_secs(request.expires_in_secs.get());
    match sandbox.preview_url(port, request.signed, ttl).await {
        Ok(result) => (
            StatusCode::CREATED,
            Json(PreviewUrlResponse {
                url: result.url,
                token: if request.signed { None } else { result.token },
            }),
        )
            .into_response(),
        Err(err) => ApiError::new(StatusCode::CONFLICT, err.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct SshAccessRequest {
    ttl_minutes: f64,
}

async fn create_ssh_access(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
    request: Result<Json<SshAccessRequest>, JsonRejection>,
) -> Response {
    let Json(request) = match request {
        Ok(request) => request,
        Err(rejection) => return json_error(rejection),
    };
    let run_id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    if let Err(err) = validate_ttl_minutes(request.ttl_minutes) {
        return err.into_response();
    }
    let record = match load_record(&state, &scope, run_id).await {
        Ok(record) => record,
        Err(err) => return err.into_response(),
    };
    if record.provider == "local" {
        return ApiError::new(
            StatusCode::CONFLICT,
            "Sandbox provider does not support access commands.",
        )
        .into_response();
    }
    let sandbox = match reconnect(&state, &scope, run_id, &record).await {
        Ok(sandbox) => sandbox,
        Err(err) => return err.into_response(),
    };
    let ttl = Duration::from_secs_f64(request.ttl_minutes * 60.0);
    let result = if sandbox.supports_ssh() {
        sandbox.ssh_access(ttl).await.map(Some)
    } else if sandbox.supports_shell_command() {
        sandbox.shell_command().await.map(Some)
    } else {
        Ok(None)
    };
    match result {
        Ok(Some(command)) => {
            (StatusCode::CREATED, Json(SshAccessResponse { command })).into_response()
        }
        Ok(None) => ApiError::new(
            StatusCode::CONFLICT,
            "Sandbox provider does not support access commands.",
        )
        .into_response(),
        Err(err) => ApiError::new(StatusCode::CONFLICT, err.to_string()).into_response(),
    }
}

async fn list_sandboxes(
    State(state): State<Arc<SandboxPorts>>,
    Extension(scope): Extension<ProjectScope>,
    request: Request,
) -> Response {
    match state.inventory.list_managed(&scope).await {
        Ok(response) => Json(scrub_response(response, request.headers())).into_response(),
        Err(PortError::NotConnected(detail)) => {
            ApiError::new(StatusCode::NOT_IMPLEMENTED, detail).into_response()
        }
        Err(err) => {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
        }
    }
}

async fn retrieve_sandbox(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
    request: Request,
) -> Response {
    match state.inventory.get_managed_by_native_id(&scope, &id).await {
        Ok(info) => Json(info).into_response(),
        Err(InventoryError::Port(PortError::NotConnected(detail))) => {
            ApiError::new(StatusCode::NOT_IMPLEMENTED, detail).into_response()
        }
        Err(InventoryError::Port(err)) => {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
        }
        Err(InventoryError::Lookup(InventoryLookupError::NotFound { id })) => ApiError::not_found(format!(
            "No provider found a Scarlett-managed sandbox with id '{id}'."
        ))
        .into_response(),
        Err(InventoryError::Lookup(InventoryLookupError::Conflict { id, providers })) => ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "More than one provider matched sandbox id '{id}': {}.",
                providers.join(", ")
            ),
        )
        .into_response(),
        Err(InventoryError::Lookup(InventoryLookupError::ProviderUnavailable { id, errors })) => ApiError::new(
            StatusCode::BAD_GATEWAY,
            format!(
                "Provider lookup for sandbox id '{}' failed before a definitive result could be determined: {}.",
                scrub_text(&id, request.headers()),
                errors
                    .iter()
                    .map(|error| format!("{}: {}", scrub_text(&error.provider, request.headers()), scrub_text(&error.message, request.headers())))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        )
        .into_response(),
    }
}

fn scrub_response(
    mut response: SandboxListResponse,
    headers: &axum::http::HeaderMap,
) -> SandboxListResponse {
    for error in &mut response.meta.provider_errors {
        error.provider = scrub_text(&error.provider, headers);
        error.message = scrub_text(&error.message, headers);
    }
    response
}

fn scrub_text(text: &str, headers: &axum::http::HeaderMap) -> String {
    use scarlett_scrub::{Policy, Redactor};
    use std::sync::{Mutex, OnceLock};
    static REDACTOR: OnceLock<Mutex<Option<Redactor>>> = OnceLock::new();
    let cell = REDACTOR.get_or_init(|| Mutex::new(Redactor::from_env(Policy::Secrets).ok()));
    let Ok(guard) = cell.lock() else {
        return "**redacted**".to_string();
    };
    let Some(redactor) = guard.as_ref() else {
        return "**redacted**".to_string();
    };
    redactor
        .for_client(headers)
        .text(text)
        .unwrap_or_else(|| text.to_string())
}

async fn retrieve_run_sandbox(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
) -> Response {
    let run_id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let record = match load_record(&state, &scope, run_id).await {
        Ok(record) => record,
        Err(err) => return err.into_response(),
    };
    let sandbox = match state.providers.attach(&scope, run_id, &record).await {
        Ok(sandbox) => sandbox,
        Err(err) => {
            return match err {
                PortError::SecretStore => ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "secret store operation failed",
                )
                .into_response(),
                PortError::NotConnected(detail) => {
                    ApiError::new(StatusCode::NOT_IMPLEMENTED, detail).into_response()
                }
                other => ApiError::new(StatusCode::CONFLICT, other.to_string()).into_response(),
            };
        }
    };
    match sandbox.describe().await {
        Ok(status) => Json(SandboxDetails {
            sandbox: RunSandboxInstanceWire::from(&record),
            status,
        })
        .into_response(),
        Err(err) => ApiError::new(
            StatusCode::CONFLICT,
            format!(
                "Failed to describe {} sandbox '{}': {}",
                record.provider, record.runtime.id, err
            ),
        )
        .into_response(),
    }
}

async fn list_sandbox_services(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
) -> Response {
    let run_id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let record = match load_record(&state, &scope, run_id).await {
        Ok(record) => record,
        Err(err) => return err.into_response(),
    };
    let sandbox = match reconnect(&state, &scope, run_id, &record).await {
        Ok(sandbox) => sandbox,
        Err(err) => return err.into_response(),
    };
    if !sandbox.supports_services() {
        return ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            format!(
                "sandbox provider `{}` does not support background services",
                record.provider
            ),
        )
        .into_response();
    }
    match sandbox.listening_ports().await {
        Ok(ports) => Json(SandboxServiceListResponse {
            data: services_from_ports(ports, &record.provider),
        })
        .into_response(),
        Err(err) => ApiError::new(
            StatusCode::CONFLICT,
            format!("sandbox service discovery failed: {err}"),
        )
        .into_response(),
    }
}

fn services_from_ports(ports: Vec<ListeningPort>, provider: &str) -> Vec<SandboxService> {
    let mut grouped = BTreeMap::<u16, SandboxService>::new();
    for listener in ports {
        let service = grouped
            .entry(listener.port)
            .or_insert_with(|| SandboxService {
                port: listener.port,
                addresses: Vec::new(),
                processes: Vec::new(),
                preview_supported: provider == "daytona" && (3000..=9999).contains(&listener.port),
            });
        push_unique(&mut service.addresses, listener.address);
        if let Some(process) = listener.process {
            push_unique(&mut service.processes, process);
        }
    }
    let mut services: Vec<_> = grouped.into_values().collect();
    services.sort_by_key(|service| (!service.preview_supported, service.port));
    services
}

fn push_unique(values: &mut Vec<String>, value: String) {
    if !values.contains(&value) {
        values.push(value);
    }
}

async fn create_sandbox_vnc_preview(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
) -> Response {
    let run_id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let record = match load_record(&state, &scope, run_id).await {
        Ok(record) => record,
        Err(err) => return err.into_response(),
    };
    if record.provider != "daytona" {
        return ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "Sandbox provider does not support VNC previews.",
        )
        .into_response();
    }
    let sandbox = match reconnect(&state, &scope, run_id, &record).await {
        Ok(sandbox) => sandbox,
        Err(err) => return err.into_response(),
    };
    if !sandbox.supports_vnc() {
        return ApiError::new(
            StatusCode::NOT_IMPLEMENTED,
            "Sandbox provider does not support VNC previews.",
        )
        .into_response();
    }
    match sandbox.vnc_viewer_url().await {
        Ok(url) => match vnc_viewer_url(&url) {
            Ok(url) => (
                StatusCode::CREATED,
                Json(VncPreviewResponse {
                    url,
                    provider: record.provider.clone(),
                    port: DEFAULT_VNC_PORT,
                    expires_in_secs: DEFAULT_VNC_TTL_SECS,
                }),
            )
                .into_response(),
            Err(err) => ApiError::new(StatusCode::CONFLICT, err).into_response(),
        },
        Err(err) => ApiError::new(StatusCode::CONFLICT, err.to_string()).into_response(),
    }
}

pub(crate) fn vnc_viewer_url(signed_url: &str) -> Result<String, String> {
    let mut url =
        url::Url::parse(signed_url).map_err(|_| "Failed to parse signed VNC URL".to_string())?;
    let preserved: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| key != "autoconnect" && key != "resize")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    url.set_path(VNC_VIEWER_PATH);
    url.set_query(None);
    {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in &preserved {
            pairs.append_pair(key, value);
        }
        pairs
            .append_pair("autoconnect", "true")
            .append_pair("resize", "scale");
    }
    Ok(url.into())
}

#[derive(Deserialize)]
struct SandboxFilesParams {
    path: String,
    #[serde(default)]
    depth: Option<usize>,
}

async fn list_sandbox_files(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
    params: Result<Query<SandboxFilesParams>, QueryRejection>,
) -> Response {
    let Query(params) = match params {
        Ok(params) => params,
        Err(rejection) => return query_error(rejection),
    };
    let run_id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let record = match load_record(&state, &scope, run_id).await {
        Ok(record) => record,
        Err(err) => return err.into_response(),
    };
    let sandbox = match reconnect(&state, &scope, run_id, &record).await {
        Ok(sandbox) => sandbox,
        Err(err) => return err.into_response(),
    };
    let depth = params.depth.unwrap_or(1);
    if depth == 0 {
        return ApiError::bad_request("depth must be at least 1.").into_response();
    }
    match sandbox.list_dir(&params.path, depth).await {
        Ok(mut entries) => {
            entries.sort_by(|left, right| left.path.cmp(&right.path));
            Json(SandboxFileListResponse {
                data: entries
                    .into_iter()
                    .map(|entry| SandboxFileEntry {
                        name: entry.path,
                        is_dir: entry.is_dir,
                        size: if entry.is_dir { None } else { entry.size },
                    })
                    .collect(),
            })
            .into_response()
        }
        Err(PortError::PathEscape) => {
            ApiError::bad_request("Path escapes the sandbox working directory.").into_response()
        }
        Err(err) => ApiError::not_found(err.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
struct SandboxFileParams {
    path: String,
}

async fn get_sandbox_file(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
    params: Result<Query<SandboxFileParams>, QueryRejection>,
) -> Response {
    let Query(params) = match params {
        Ok(params) => params,
        Err(rejection) => return query_error(rejection),
    };
    let run_id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let record = match load_record(&state, &scope, run_id).await {
        Ok(record) => record,
        Err(err) => return err.into_response(),
    };
    let sandbox = match reconnect(&state, &scope, run_id, &record).await {
        Ok(sandbox) => sandbox,
        Err(err) => return err.into_response(),
    };
    match sandbox.download(&params.path).await {
        Ok(bytes) => {
            let length = bytes.len();
            let mut response = Response::new(axum::body::Body::from(bytes));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            if let Ok(value) = length.to_string().parse() {
                response.headers_mut().insert(header::CONTENT_LENGTH, value);
            }
            response
        }
        Err(PortError::PathEscape) => {
            ApiError::bad_request("Path escapes the sandbox working directory.").into_response()
        }
        Err(err) => ApiError::not_found(err.to_string()).into_response(),
    }
}

async fn put_sandbox_file(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
    params: Result<Query<SandboxFileParams>, QueryRejection>,
    body: Bytes,
) -> Response {
    let Query(params) = match params {
        Ok(params) => params,
        Err(rejection) => return query_error(rejection),
    };
    let run_id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let projection = match state.runs.load_projection(&scope, run_id).await {
        Ok(projection) => projection,
        Err(PortError::RunNotFound) => {
            return ApiError::not_found("Run not found.").into_response();
        }
        Err(PortError::SandboxNotCreated) => {
            return ApiError::not_found("Run sandbox was not created.").into_response();
        }
        Err(PortError::NotConnected(detail)) => {
            return ApiError::new(StatusCode::NOT_IMPLEMENTED, detail).into_response();
        }
        Err(err) => {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
                .into_response();
        }
    };
    if projection.archived {
        return ApiError::new(StatusCode::CONFLICT, "Run is archived.").into_response();
    }
    let record = match projection.sandbox {
        Some(record) => record,
        None => return ApiError::not_found("Run sandbox was not created.").into_response(),
    };
    let sandbox = match reconnect(&state, &scope, run_id, &record).await {
        Ok(sandbox) => sandbox,
        Err(err) => return err.into_response(),
    };
    match sandbox.upload(&params.path, &body).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(PortError::PathEscape) => {
            ApiError::bad_request("Path escapes the sandbox working directory.").into_response()
        }
        Err(err) => {
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response()
        }
    }
}

fn authorize(req: Request, next: Next, inventory: bool) -> impl Future<Output = Response> + Send {
    async move {
        let mut request = req;
        let principal = request.extensions().get::<Principal>().cloned();
        let scope = request.extensions().get::<ProjectScope>().cloned();
        let (Some(principal), Some(scope)) = (principal, scope) else {
            return ApiError::unauthorized().into_response();
        };
        if principal.org_id() != scope.org_id() || !principal.allows_project(scope.project_id()) {
            return ApiError::not_found("Project not found.").into_response();
        }
        let access = if inventory {
            principal.require_sandbox_inventory()
        } else {
            principal.require_user()
        };
        if let Err(error) = access {
            return error.encode_run_api(Some(RequestId::new()));
        }
        next.run(request).await
    }
}

async fn authorize_run(request: Request, next: Next) -> Response {
    authorize(request, next, false).await
}

async fn authorize_inventory(request: Request, next: Next) -> Response {
    authorize(request, next, true).await
}

pub(crate) fn validate_ttl_minutes(ttl_minutes: f64) -> Result<(), ApiError> {
    if ttl_minutes.is_finite() && (1.0..=1440.0).contains(&ttl_minutes) {
        Ok(())
    } else {
        Err(ApiError::bad_request(
            "ttl_minutes must be between 1 and 1440.",
        ))
    }
}

pub fn routes<S>(state: Arc<SandboxPorts>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let run_routes = Router::new()
        .route("/runs/{id}/preview", post(generate_preview_url))
        .route("/runs/{id}/ssh", post(create_ssh_access))
        .route("/runs/{id}/sandbox", get(retrieve_run_sandbox))
        .route("/runs/{id}/sandbox/vnc", post(create_sandbox_vnc_preview))
        .route("/runs/{id}/sandbox/services", get(list_sandbox_services))
        .route("/runs/{id}/sandbox/files", get(list_sandbox_files))
        .route(
            "/runs/{id}/sandbox/file",
            get(get_sandbox_file).put(put_sandbox_file),
        )
        .layer(middleware::from_fn(authorize_run));
    let inventory_routes = Router::new()
        .route("/sandboxes", get(list_sandboxes))
        .route("/sandboxes/{id}", get(retrieve_sandbox))
        .layer(middleware::from_fn(authorize_inventory));
    Router::new()
        .merge(run_routes)
        .merge(inventory_routes)
        .with_state(state)
}

pub struct RouteMetadata {
    pub method: &'static str,
    pub path: &'static str,
    pub operation: &'static str,
}

pub const ROUTE_METADATA: &[RouteMetadata] = &[
    RouteMetadata {
        method: "POST",
        path: "/api/v1/runs/{id}/preview",
        operation: "generatePreviewUrl",
    },
    RouteMetadata {
        method: "POST",
        path: "/api/v1/runs/{id}/ssh",
        operation: "createRunSshAccess",
    },
    RouteMetadata {
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox",
        operation: "retrieveRunSandbox",
    },
    RouteMetadata {
        method: "POST",
        path: "/api/v1/runs/{id}/sandbox/vnc",
        operation: "createSandboxVncPreview",
    },
    RouteMetadata {
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/services",
        operation: "listSandboxServices",
    },
    RouteMetadata {
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/files",
        operation: "listSandboxFiles",
    },
    RouteMetadata {
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/file",
        operation: "getSandboxFile",
    },
    RouteMetadata {
        method: "PUT",
        path: "/api/v1/runs/{id}/sandbox/file",
        operation: "putSandboxFile",
    },
    RouteMetadata {
        method: "GET",
        path: "/api/v1/sandboxes",
        operation: "listSandboxes",
    },
    RouteMetadata {
        method: "GET",
        path: "/api/v1/sandboxes/{id}",
        operation: "retrieveSandbox",
    },
];
