use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;

const PREVIEW_TOKEN_HEADER: &str = "x-daytona-preview-token";
const DEFAULT_VNC_PORT: u16 = 6080;
const DEFAULT_VNC_TTL_SECS: u64 = 3600;
const VNC_VIEWER_PATH: &str = "/vnc.html";
const MAX_LIST_DEPTH: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunId([u8; 16]);

impl RunId {
    pub fn parse(text: &str) -> Result<Self, ()> {
        if text.len() != 26 {
            return Err(());
        }
        let mut chars = text.chars();
        let first = chars.next().ok_or(())?;
        let first_digit = decode_crockford(first).ok_or(())?;
        if first_digit > 7 {
            return Err(());
        }
        let mut value: u128 = u128::from(first_digit);
        for ch in chars {
            let digit = decode_crockford(ch).ok_or(())?;
            value = (value << 5) | u128::from(digit);
        }
        Ok(Self(value.to_be_bytes()))
    }
}

fn decode_crockford(ch: char) -> Option<u8> {
    match ch {
        '0'..='9' => Some(ch as u8 - b'0'),
        'A'..='H' => Some(ch as u8 - b'A' + 10),
        'J'..='K' => Some(ch as u8 - b'J' + 18),
        'M'..='N' => Some(ch as u8 - b'M' + 20),
        'P'..='T' => Some(ch as u8 - b'P' + 22),
        'V'..='Z' => Some(ch as u8 - b'V' + 27),
        'a'..='h' => Some(ch as u8 - b'a' + 10),
        'j'..='k' => Some(ch as u8 - b'j' + 18),
        'm'..='n' => Some(ch as u8 - b'm' + 20),
        'p'..='t' => Some(ch as u8 - b'p' + 22),
        'v'..='z' => Some(ch as u8 - b'v' + 27),
        'I' | 'i' | 'L' | 'l' => Some(1),
        'O' | 'o' => Some(0),
        _ => None,
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let value = u128::from_be_bytes(self.0);
        let mut buf = [b'0'; 26];
        let mut remaining = value;
        for i in (0..26).rev() {
            buf[i] = ALPHABET[(remaining & 0x1F) as usize];
            remaining >>= 5;
        }
        f.write_str(std::str::from_utf8(&buf).map_err(|_| fmt::Error)?)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Principal {
    User {
        org: String,
        project_ids: Vec<String>,
    },
    Worker {
        org: String,
        project_ids: Vec<String>,
        run_id: RunId,
        has_agent_run_tools: bool,
    },
}

impl Principal {
    fn allows_scope(&self, scope: &ProjectScope) -> bool {
        let (org, project_ids) = match self {
            Self::User { org, project_ids } | Self::Worker { org, project_ids, .. } => {
                (org, project_ids)
            }
        };
        org == &scope.org && project_ids.contains(&scope.project)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectScope {
    pub org: String,
    pub project: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SandboxRuntime {
    pub id: String,
    pub working_directory: String,
    pub repo_cloned: Option<bool>,
    pub clone_origin_url: Option<String>,
    pub clone_branch: Option<String>,
    pub workspace_root: Option<String>,
    pub repos_root: Option<String>,
    pub primary_repo_path: Option<String>,
    pub primary_repo_link: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSandboxInstance {
    pub provider: String,
    pub image: Option<String>,
    pub snapshot: Option<String>,
    pub runtime: SandboxRuntime,
    pub ready_duration_ms: Option<u64>,
    pub retained: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunProjection {
    pub sandbox: Option<RunSandboxInstance>,
    pub archived: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxState {
    Creating,
    Starting,
    Running,
    Stopping,
    Stopped,
    Pausing,
    Paused,
    Resuming,
    Archiving,
    Archived,
    Restoring,
    Resizing,
    Forking,
    Snapshotting,
    Deleting,
    Deleted,
    Error,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxStatus {
    pub id: String,
    pub state: SandboxState,
    #[serde(default)]
    pub provider_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxInfo {
    pub provider: String,
    pub status: SandboxStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProviderError {
    pub provider: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxListMeta {
    pub provider_errors: Vec<ProviderError>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxListResponse {
    pub data: Vec<SandboxInfo>,
    pub meta: SandboxListMeta,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxDetails {
    pub sandbox: RunSandboxInstanceWire,
    pub status: SandboxStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunSandboxInstanceWire {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    pub runtime: SandboxRuntimeWire,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retained: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxRuntimeWire {
    pub id: String,
    pub working_directory: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_cloned: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clone_origin_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clone_branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repos_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_repo_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_repo_link: Option<String>,
}

impl From<&RunSandboxInstance> for RunSandboxInstanceWire {
    fn from(record: &RunSandboxInstance) -> Self {
        Self {
            provider: record.provider.clone(),
            image: record.image.clone(),
            snapshot: record.snapshot.clone(),
            runtime: SandboxRuntimeWire {
                id: record.runtime.id.clone(),
                working_directory: record.runtime.working_directory.clone(),
                repo_cloned: record.runtime.repo_cloned,
                clone_origin_url: record.runtime.clone_origin_url.clone(),
                clone_branch: record.runtime.clone_branch.clone(),
                workspace_root: record.runtime.workspace_root.clone(),
                repos_root: record.runtime.repos_root.clone(),
                primary_repo_path: record.runtime.primary_repo_path.clone(),
                primary_repo_link: record.runtime.primary_repo_link.clone(),
            },
            ready_duration_ms: record.ready_duration_ms,
            retained: record.retained,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxFileEntry {
    pub name: String,
    pub is_dir: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxFileListResponse {
    pub data: Vec<SandboxFileEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListeningPort {
    pub port: u16,
    pub address: String,
    pub process: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxService {
    pub port: u16,
    pub addresses: Vec<String>,
    pub processes: Vec<String>,
    pub preview_supported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SandboxServiceListResponse {
    pub data: Vec<SandboxService>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewResult {
    pub url: String,
    pub token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PreviewUrlResponse {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SshAccessResponse {
    pub command: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct VncPreviewResponse {
    pub url: String,
    pub provider: String,
    pub port: u16,
    pub expires_in_secs: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum PortError {
    #[error("run not found")]
    RunNotFound,
    #[error("run sandbox was not created")]
    SandboxNotCreated,
    #[error("secret store operation failed")]
    SecretStore,
    #[error("provider error: {0}")]
    Provider(String),
    #[error("sandbox gone or inaccessible: {0}")]
    Reconnect(String),
    #[error("path escapes the sandbox working directory")]
    PathEscape,
    #[error("{0}")]
    NotConnected(&'static str),
}

#[async_trait]
pub trait RunPort: Send + Sync {
    async fn load_projection(
        &self,
        scope: &ProjectScope,
        run_id: RunId,
    ) -> Result<RunProjection, PortError>;
}

#[async_trait]
pub trait SandboxHandle: Send + Sync {
    async fn describe(&self) -> Result<SandboxStatus, PortError>;
    async fn reconnect(&self) -> Result<(), PortError>;
    fn supports_preview(&self) -> bool;
    async fn preview_url(&self, port: u16, signed: bool, ttl: Duration) -> Result<PreviewResult, PortError>;
    fn provider_kind(&self) -> &str;
    fn supports_ssh(&self) -> bool;
    async fn ssh_access(&self, ttl: Duration) -> Result<String, PortError>;
    fn supports_shell_command(&self) -> bool;
    async fn shell_command(&self) -> Result<String, PortError>;
    fn supports_services(&self) -> bool;
    async fn listening_ports(&self) -> Result<Vec<ListeningPort>, PortError>;
    fn supports_vnc(&self) -> bool;
    async fn vnc_viewer_url(&self) -> Result<String, PortError>;
    async fn list_dir(&self, requested_path: &str, depth: usize) -> Result<Vec<FileEntry>, PortError>;
    async fn download(&self, requested_path: &str) -> Result<Vec<u8>, PortError>;
    async fn upload(&self, requested_path: &str, contents: &[u8]) -> Result<(), PortError>;
}

#[async_trait]
pub trait ProviderPort: Send + Sync {
    async fn attach(&self, scope: &ProjectScope, run_id: RunId, record: &RunSandboxInstance)
        -> Result<Arc<dyn SandboxHandle>, PortError>;
}

#[async_trait]
pub trait InventoryPort: Send + Sync {
    async fn list_managed(
        &self,
        scope: &ProjectScope,
    ) -> Result<SandboxListResponse, PortError>;
    async fn get_managed_by_native_id(
        &self,
        scope: &ProjectScope,
        native_id: &str,
    ) -> Result<SandboxInfo, InventoryError>;
}

#[derive(Debug)]
pub enum InventoryError {
    Lookup(InventoryLookupError),
    Port(PortError),
}

#[derive(Debug)]
pub enum InventoryLookupError {
    NotFound { id: String },
    Conflict { id: String, providers: Vec<String> },
    ProviderUnavailable { id: String, errors: Vec<ProviderError> },
}

#[derive(Clone)]
pub struct SandboxPorts {
    pub runs: Arc<dyn RunPort>,
    pub providers: Arc<dyn ProviderPort>,
    pub inventory: Arc<dyn InventoryPort>,
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub detail: String,
}

impl ApiError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self { status, detail: detail.into() }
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
        let request_id = uuid::Uuid::new_v4().to_string();
        let title = self.status.canonical_reason().unwrap_or("Unknown").to_string();
        let body = json!({
            "errors": [{
                "status": self.status.as_u16().to_string(),
                "title": title,
                "detail": self.detail,
                "request_id": request_id,
            }],
            "request_id": request_id,
        });
        let mut response = (self.status, Json(body)).into_response();
        if let Ok(value) = request_id.parse() {
            response.headers_mut().insert("x-request-id", value);
        }
        response
    }
}

fn parse_run_id_path(id: &str) -> Result<RunId, ApiError> {
    RunId::parse(id).map_err(|_| ApiError::bad_request("Invalid run ID."))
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
            PortError::SandboxNotCreated => {
                ApiError::not_found("Run sandbox was not created.")
            }
            PortError::NotConnected(detail) => {
                ApiError::new(StatusCode::NOT_IMPLEMENTED, detail)
            }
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
            PortError::SecretStore => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "secret store operation failed")
            }
            PortError::NotConnected(detail) => {
                ApiError::new(StatusCode::NOT_IMPLEMENTED, detail)
            }
            other => ApiError::new(StatusCode::CONFLICT, other.to_string()),
        })?;
    sandbox.reconnect().await.map_err(|err| {
        ApiError::new(StatusCode::CONFLICT, err.to_string())
    })?;
    Ok(sandbox)
}

#[derive(Deserialize)]
struct PreviewUrlRequest {
    port: i64,
    expires_in_secs: u64,
    #[serde(default)]
    signed: bool,
}

async fn generate_preview_url(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
    Json(request): Json<PreviewUrlRequest>,
) -> Response {
    let run_id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let Some(port) = u16::try_from(request.port).ok().filter(|port| *port != 0) else {
        return ApiError::bad_request("Port must be between 1 and 65535.").into_response();
    };
    if request.expires_in_secs == 0 || request.expires_in_secs > 86400 {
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
    let ttl = Duration::from_secs(request.expires_in_secs);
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
    Json(request): Json<SshAccessRequest>,
) -> Response {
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
        Ok(Some(command)) => (StatusCode::CREATED, Json(SshAccessResponse { command })).into_response(),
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
) -> Response {
    match state.inventory.list_managed(&scope).await {
        Ok(response) => Json(response).into_response(),
        Err(PortError::NotConnected(detail)) => {
            ApiError::new(StatusCode::NOT_IMPLEMENTED, detail).into_response()
        }
        Err(err) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn retrieve_sandbox(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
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
            "No provider found a Fabro-managed sandbox with id '{id}'."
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
                "Provider lookup for sandbox id '{id}' failed before a definitive result could be determined: {}.",
                errors
                    .iter()
                    .map(|e| format!("{}: {}", e.provider, e.message))
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        )
        .into_response(),
    }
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
        let service = grouped.entry(listener.port).or_insert_with(|| SandboxService {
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
    let mut url = url::Url::parse(signed_url).map_err(|_| "Failed to parse signed VNC URL".to_string())?;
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
    Query(params): Query<SandboxFilesParams>,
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
    let depth = params.depth.unwrap_or(1).min(MAX_LIST_DEPTH);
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
        Err(PortError::PathEscape) => ApiError::bad_request("Path escapes the sandbox working directory.").into_response(),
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
    Query(params): Query<SandboxFileParams>,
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
    match sandbox.download(&params.path).await {
        Ok(bytes) => {
            let mut response = Response::new(axum::body::Body::from(bytes.clone()));
            response.headers_mut().insert(
                header::CONTENT_TYPE,
                "application/octet-stream".parse().unwrap_or_else(|_| header::HeaderValue::from_static("application/octet-stream")),
            );
            if let Ok(value) = bytes.len().to_string().parse() {
                response.headers_mut().insert(header::CONTENT_LENGTH, value);
            }
            response
        }
        Err(PortError::PathEscape) => ApiError::bad_request("Path escapes the sandbox working directory.").into_response(),
        Err(err) => ApiError::not_found(err.to_string()).into_response(),
    }
}

async fn put_sandbox_file(
    State(state): State<Arc<SandboxPorts>>,
    Path(id): Path<String>,
    Extension(scope): Extension<ProjectScope>,
    Query(params): Query<SandboxFileParams>,
    body: Bytes,
) -> Response {
    let run_id = match parse_run_id_path(&id) {
        Ok(id) => id,
        Err(err) => return err.into_response(),
    };
    let projection = match state.runs.load_projection(&scope, run_id).await {
        Ok(projection) => projection,
        Err(PortError::RunNotFound) => return ApiError::not_found("Run not found.").into_response(),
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
        Err(PortError::PathEscape) => ApiError::bad_request("Path escapes the sandbox working directory.").into_response(),
        Err(err) => ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
            .into_response(),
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
        if !principal.allows_scope(&scope) {
            return ApiError::not_found("Project not found.").into_response();
        }
        match principal {
            Principal::User { .. } => {}
            Principal::Worker { has_agent_run_tools: true, .. } if inventory => {}
            Principal::Worker { .. } => return ApiError::forbidden().into_response(),
        }
        request.extensions_mut().insert(scope);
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
    RouteMetadata { method: "POST", path: "/api/v1/runs/{id}/preview", operation: "generatePreviewUrl" },
    RouteMetadata { method: "POST", path: "/api/v1/runs/{id}/ssh", operation: "createRunSshAccess" },
    RouteMetadata { method: "GET", path: "/api/v1/runs/{id}/sandbox", operation: "retrieveRunSandbox" },
    RouteMetadata { method: "POST", path: "/api/v1/runs/{id}/sandbox/vnc", operation: "createSandboxVncPreview" },
    RouteMetadata { method: "GET", path: "/api/v1/runs/{id}/sandbox/services", operation: "listSandboxServices" },
    RouteMetadata { method: "GET", path: "/api/v1/runs/{id}/sandbox/files", operation: "listSandboxFiles" },
    RouteMetadata { method: "GET", path: "/api/v1/runs/{id}/sandbox/file", operation: "getSandboxFile" },
    RouteMetadata { method: "PUT", path: "/api/v1/runs/{id}/sandbox/file", operation: "putSandboxFile" },
    RouteMetadata { method: "GET", path: "/api/v1/sandboxes", operation: "listSandboxes" },
    RouteMetadata { method: "GET", path: "/api/v1/sandboxes/{id}", operation: "retrieveSandbox" },
];

pub fn register<S>(router: Router<S>, state: Arc<SandboxPorts>) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    router.nest("/api/v1", routes(state))
}

struct Unconnected;

#[async_trait]
impl RunPort for Unconnected {
    async fn load_projection(
        &self,
        _scope: &ProjectScope,
        _run_id: RunId,
    ) -> Result<RunProjection, PortError> {
        Err(PortError::NotConnected("Run records are not connected."))
    }
}

#[async_trait]
impl ProviderPort for Unconnected {
    async fn attach(
        &self,
        _scope: &ProjectScope,
        _run_id: RunId,
        _record: &RunSandboxInstance,
    ) -> Result<Arc<dyn SandboxHandle>, PortError> {
        Err(PortError::NotConnected("Sandbox providers are not connected."))
    }
}

struct UnconnectedInventory;

#[async_trait]
impl InventoryPort for UnconnectedInventory {
    async fn list_managed(
        &self,
        _scope: &ProjectScope,
    ) -> Result<SandboxListResponse, PortError> {
        Err(PortError::NotConnected("Sandbox inventory is not connected."))
    }

    async fn get_managed_by_native_id(
        &self,
        _scope: &ProjectScope,
        _native_id: &str,
    ) -> Result<SandboxInfo, InventoryError> {
        Err(InventoryError::Port(PortError::NotConnected(
            "Sandbox inventory is not connected.",
        )))
    }
}

pub fn live_state() -> Arc<SandboxPorts> {
    let unconnected = Arc::new(Unconnected);
    Arc::new(SandboxPorts {
        runs: unconnected.clone(),
        providers: unconnected,
        inventory: Arc::new(UnconnectedInventory),
    })
}

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    register(Router::new(), live_state())
}
