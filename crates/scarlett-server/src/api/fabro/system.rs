#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;

mod model;
mod resources;
mod runs;
mod settings;
mod vault;

pub use model::*;
pub use resources::{
    CgroupMemory, CpuSample, DiskSample, HostResources, MemorySample, ResourceSampler,
};
pub use runs::{ParentScopeHeld, PrunePlan, RunRecord, RunStatus, RunStore, SystemRunStore};
pub use settings::*;
pub use vault::{SecretNameLookup, VaultNameLookup, VaultNameSnapshot};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemError {
    Unauthorized(String),
    BadRequest(String),
    NotFound(String),
    Store(String),
    Vault(String),
    Resources(String),
    Forbidden(String),
    Conflict(String),
}

impl SystemError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::Store(_) | Self::Vault(_) | Self::Resources(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }
}

impl fmt::Display for SystemError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unauthorized(message)
            | Self::BadRequest(message)
            | Self::NotFound(message)
            | Self::Store(message)
            | Self::Vault(message)
            | Self::Resources(message)
            | Self::Forbidden(message)
            | Self::Conflict(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for SystemError {}

pub trait ErrorEncoder: Send + Sync {
    fn encode(&self, error: &SystemError, headers: &HeaderMap) -> Response;
}

#[derive(Clone)]
pub struct SystemState {
    pub runs: Arc<dyn RunStore>,
    pub settings: Arc<dyn SettingsProvider>,
    pub vault: Arc<dyn SecretNameLookup>,
    pub resources: Arc<ResourceSampler>,
    pub authorization: Arc<dyn RequestAuthorization>,
    pub errors: Arc<dyn ErrorEncoder>,
    pub started_at: Instant,
}

impl SystemState {
    pub fn new(
        runs: Arc<dyn RunStore>,
        settings: Arc<dyn SettingsProvider>,
        vault: Arc<dyn SecretNameLookup>,
        resources: Arc<ResourceSampler>,
        authorization: Arc<dyn RequestAuthorization>,
        errors: Arc<dyn ErrorEncoder>,
        started_at: Instant,
    ) -> Self {
        Self {
            runs,
            settings,
            vault,
            resources,
            authorization,
            errors,
            started_at,
        }
    }
}

pub fn process_started_at() -> Instant {
    static STARTED_AT: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    *STARTED_AT
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestScope {
    pub project_id: String,
    pub host_global_allowed: bool,
}

pub trait RequestAuthorization: Send + Sync {
    fn authorize<'a>(
        &'a self,
        headers: &'a HeaderMap,
    ) -> Pin<Box<dyn Future<Output = Result<RequestScope, SystemError>> + Send + 'a>>;
}

#[derive(Clone)]
struct AuthorizedScope(RequestScope);

impl AuthorizedScope {
    fn require_host_global(&self) -> Result<(), SystemError> {
        if self.0.host_global_allowed {
            Ok(())
        } else {
            Err(SystemError::Forbidden(
                "host-global system data requires an unrestricted principal".to_owned(),
            ))
        }
    }

    fn project_id(&self) -> &str {
        &self.0.project_id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteMethod {
    Get,
    Post,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Operation {
    pub method: RouteMethod,
    pub path: &'static str,
    pub operation_id: &'static str,
}

pub const OPERATIONS: [Operation; 7] = [
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/settings",
        operation_id: "retrieveServerSettings",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/system/info",
        operation_id: "getSystemInfo",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/system/integrations",
        operation_id: "getSystemIntegrations",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/system/resources",
        operation_id: "getSystemResources",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/system/df",
        operation_id: "getSystemDiskUsage",
    },
    Operation {
        method: RouteMethod::Get,
        path: "/api/v1/system/repair/runs",
        operation_id: "getSystemRepairRuns",
    },
    Operation {
        method: RouteMethod::Post,
        path: "/api/v1/system/prune/runs",
        operation_id: "pruneRuns",
    },
];

fn routes(state: SystemState) -> Router {
    Router::new()
        .route("/settings", get(get_server_settings))
        .route("/system/info", get(get_system_info))
        .route("/system/integrations", get(get_system_integrations))
        .route("/system/resources", get(get_system_resources))
        .route("/system/df", get(get_system_df))
        .route("/system/repair/runs", get(get_system_repair_runs))
        .route("/system/prune/runs", post(prune_runs))
        .route_layer(middleware::from_fn_with_state(state.clone(), authorize))
        .with_state(state)
}

pub fn register_routes(router: Router, state: SystemState) -> Router {
    router.nest("/api/v1", routes(state))
}

async fn authorize(State(state): State<SystemState>, mut request: Request, next: Next) -> Response {
    match state.authorization.authorize(request.headers()).await {
        Ok(scope) => {
            request.extensions_mut().insert(AuthorizedScope(scope));
            next.run(request).await
        }
        Err(error) => error_response(&state, &error, request.headers()),
    }
}

fn error_response(state: &SystemState, error: &SystemError, headers: &HeaderMap) -> Response {
    state.errors.encode(error, headers)
}

async fn get_server_settings(
    State(state): State<SystemState>,
    scope: axum::Extension<AuthorizedScope>,
    headers: HeaderMap,
) -> Response {
    match scope.require_host_global() {
        Ok(()) => Json(state.settings.settings().redacted()).into_response(),
        Err(error) => error_response(&state, &error, &headers),
    }
}

async fn get_system_info(
    State(state): State<SystemState>,
    scope: axum::Extension<AuthorizedScope>,
    headers: HeaderMap,
) -> Response {
    match system_info(&state, &scope).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => error_response(&state, &error, &headers),
    }
}

async fn system_info(
    state: &SystemState,
    scope: &AuthorizedScope,
) -> Result<SystemInfoResponse, SystemError> {
    scope.require_host_global()?;
    let settings = state.settings.settings();
    let counts = state.runs.counts(scope.project_id()).await?;
    Ok(SystemInfoResponse {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        server_url: settings.server.web.url,
        git_sha: option_env!("FABRO_GIT_SHA").map(str::to_owned),
        build_date: option_env!("FABRO_BUILD_DATE").map(str::to_owned),
        profile: option_env!("FABRO_BUILD_PROFILE").map(str::to_owned),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        storage_engine: "postgres".to_owned(),
        storage_dir: settings.server.storage.root,
        uptime_secs: saturating_i64(state.started_at.elapsed().as_secs()),
        runs: counts,
        sandbox_provider: settings.sandbox_provider,
    })
}

async fn get_system_integrations(
    State(state): State<SystemState>,
    scope: axum::Extension<AuthorizedScope>,
    headers: HeaderMap,
) -> Response {
    match integrations(&state, &scope).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => error_response(&state, &error, &headers),
    }
}

async fn integrations(
    state: &SystemState,
    scope: &AuthorizedScope,
) -> Result<SystemIntegrationsResponse, SystemError> {
    scope.require_host_global()?;
    let settings = state.settings.settings();
    let vault = state
        .vault
        .snapshot()
        .await
        .map_err(|_| SystemError::Vault("secret store operation failed".to_owned()))?;
    let github = vault::github_status(&settings.server.integrations.github, &vault);
    let slack = vault::slack_status(&settings.server.integrations.slack, &vault);
    Ok(SystemIntegrationsResponse {
        data: vec![github, slack],
    })
}

async fn get_system_resources(
    State(state): State<SystemState>,
    scope: axum::Extension<AuthorizedScope>,
    headers: HeaderMap,
) -> Response {
    match resources_response(&state, &scope).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => error_response(&state, &error, &headers),
    }
}

async fn resources_response(
    state: &SystemState,
    scope: &AuthorizedScope,
) -> Result<SystemResourcesResponse, SystemError> {
    scope.require_host_global()?;
    let settings = state.settings.settings();
    let storage_root = settings.server.storage.root;
    let (managed_bytes, reclaimable_bytes) = state
        .resources
        .managed_usage(state.runs.as_ref(), &storage_root)
        .await?;
    let sampler = state.resources.clone();
    tokio::task::spawn_blocking(move || {
        sampler.sample(&storage_root, managed_bytes, reclaimable_bytes)
    })
    .await
    .map_err(|error| SystemError::Resources(error.to_string()))?
}

#[derive(Debug, Deserialize)]
struct DfParams {
    #[serde(default)]
    verbose: bool,
}

async fn get_system_df(
    State(state): State<SystemState>,
    scope: axum::Extension<AuthorizedScope>,
    axum::extract::Query(params): axum::extract::Query<DfParams>,
    headers: HeaderMap,
) -> Response {
    match disk_usage(state.runs.as_ref(), scope.project_id(), params.verbose).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => error_response(&state, &error, &headers),
    }
}

async fn disk_usage(
    store: &dyn RunStore,
    project_id: &str,
    verbose: bool,
) -> Result<DiskUsageResponse, SystemError> {
    summarize_disk_usage(store.list(project_id).await?, verbose)
}

pub async fn host_disk_usage(store: &dyn RunStore) -> Result<DiskUsageResponse, SystemError> {
    summarize_disk_usage(store.list_all().await?, false)
}

fn summarize_disk_usage(
    mut records: Vec<RunRecord>,
    verbose: bool,
) -> Result<DiskUsageResponse, SystemError> {
    records.sort_by(|left, right| {
        right
            .started_at
            .cmp(&left.started_at)
            .then_with(|| right.id.cmp(&left.id))
    });
    let runs = records
        .iter()
        .map(|record| DiskUsageRunRow {
            run_id: record.id.clone(),
            workflow_name: record.workflow_name.clone(),
            status: record.status.as_str().to_owned(),
            start_time: record
                .started_at
                .map(|time| time.to_rfc3339())
                .unwrap_or_default(),
            size_bytes: saturating_i64(record.size_bytes),
            reclaimable: !record.status.is_active(),
        })
        .collect::<Vec<_>>();
    let active = runs.iter().filter(|run| !run.reclaimable).count();
    let size = runs
        .iter()
        .try_fold(0_u64, |total, run| {
            total.checked_add(run.size_bytes.max(0) as u64)
        })
        .ok_or_else(|| SystemError::Store("run size overflow".to_owned()))?;
    let reclaimable = runs
        .iter()
        .filter(|run| run.reclaimable)
        .try_fold(0_u64, |total, run| {
            total.checked_add(run.size_bytes.max(0) as u64)
        })
        .ok_or_else(|| SystemError::Store("run size overflow".to_owned()))?;
    Ok(DiskUsageResponse {
        summary: vec![
            DiskUsageSummaryRow {
                kind: "runs",
                count: Some(saturating_i64(runs.len())),
                active: Some(saturating_i64(active)),
                size_bytes: saturating_i64(size),
                reclaimable_bytes: Some(saturating_i64(reclaimable)),
            },
            DiskUsageSummaryRow {
                kind: "logs",
                count: Some(0),
                active: None,
                size_bytes: 0,
                reclaimable_bytes: Some(0),
            },
            DiskUsageSummaryRow {
                kind: "other",
                count: None,
                active: None,
                size_bytes: 0,
                reclaimable_bytes: Some(0),
            },
        ],
        total_size_bytes: saturating_i64(size),
        total_reclaimable_bytes: saturating_i64(reclaimable),
        runs: verbose.then_some(runs),
    })
}

async fn get_system_repair_runs() -> Response {
    Json(SystemRepairRunsResponse {
        runs: Vec::new(),
        total_count: 0,
    })
    .into_response()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PruneRunsRequest {
    #[serde(default = "default_dry_run")]
    pub dry_run: bool,
    pub before: Option<String>,
    pub workflow: Option<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub orphans: bool,
    pub older_than: Option<String>,
}

fn default_dry_run() -> bool {
    true
}

async fn prune_runs(
    State(state): State<SystemState>,
    scope: axum::Extension<AuthorizedScope>,
    headers: HeaderMap,
    Json(body): Json<PruneRunsRequest>,
) -> Response {
    match prune(&state, &scope, &body).await {
        Ok(body) => Json(body).into_response(),
        Err(error) => error_response(&state, &error, &headers),
    }
}

async fn prune(
    state: &SystemState,
    scope: &AuthorizedScope,
    request: &PruneRunsRequest,
) -> Result<PruneRunsResponse, SystemError> {
    let now = Utc::now();
    let plan = runs::plan_prune(state.runs.as_ref(), scope.project_id(), request, now).await?;
    if request.dry_run {
        return Ok(PruneRunsResponse {
            dry_run: true,
            runs: Some(plan.rows),
            total_count: saturating_i64(plan.run_ids.len()),
            total_size_bytes: saturating_i64(plan.total_size_bytes),
            deleted_count: 0,
            freed_bytes: 0,
        });
    }
    let mut deleted = 0_u64;
    for id in &plan.run_ids {
        state.runs.delete(scope.project_id(), id).await?;
        deleted = deleted.saturating_add(1);
    }
    Ok(PruneRunsResponse {
        dry_run: false,
        runs: None,
        total_count: saturating_i64(plan.run_ids.len()),
        total_size_bytes: saturating_i64(plan.total_size_bytes),
        deleted_count: saturating_i64(deleted),
        freed_bytes: saturating_i64(plan.total_size_bytes),
    })
}

pub fn parse_system_duration(raw: &str) -> Result<Duration, SystemError> {
    runs::parse_system_duration(raw)
}

pub fn saturating_i64<T>(value: T) -> i64
where
    i64: TryFrom<T>,
    T: PartialOrd + From<u8> + Copy,
{
    i64::try_from(value).unwrap_or_else(|_| {
        if value < T::from(0) {
            i64::MIN
        } else {
            i64::MAX
        }
    })
}
