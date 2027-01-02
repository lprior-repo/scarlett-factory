#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use jiff::Timestamp;
use serde::Deserialize;

mod access;
mod disk;
mod error;
mod model;
mod production;
mod resources;
mod runs;
mod settings;
mod stored_runs;
mod vault;

pub use access::{ProjectAccess, RequestScope};
pub use error::SystemError;
pub use model::*;
pub use production::state as production_state;
pub use resources::{
    CgroupMemory, CpuSample, DiskSample, HostResources, MemorySample, ResourceSampler,
};
pub use runs::{
    Deletion, HostRunUsage, ParentScope, PruneDeletion, PrunePlan, RunRecord, RunStatus, RunStore,
};
pub use settings::*;
pub use vault::{SecretNameLookup, VaultNameSnapshot};

#[cfg(test)]
mod memory;
#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct SystemState {
    pub runs: Arc<dyn RunStore>,
    pub settings: Arc<dyn SettingsProvider>,
    pub vault: Arc<dyn SecretNameLookup>,
    pub resources: Arc<ResourceSampler>,
    pub access: Arc<dyn ProjectAccess>,
    pub started_at: Option<Instant>,
}

pub fn routes(state: SystemState) -> Router {
    let host = Router::new()
        .route("/api/v1/settings", get(get_server_settings))
        .route("/api/v1/system/integrations", get(get_system_integrations))
        .route("/api/v1/system/resources", get(get_system_resources))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_reader,
        ));
    let project = Router::new()
        .route("/api/v1/system/info", get(get_system_info))
        .route("/api/v1/system/df", get(get_system_df))
        .route("/api/v1/system/repair/runs", get(get_system_repair_runs))
        .route("/api/v1/system/prune/runs", post(prune_runs))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_project,
        ));
    host.merge(project)
        .route_layer(middleware::from_fn(crate::units::contract::request_id::layer))
        .with_state(state)
}

async fn require_reader(
    State(state): State<SystemState>,
    request: Request,
    next: Next,
) -> Response {
    let (parts, body) = request.into_parts();
    match state.access.reader(&parts).await {
        Ok(()) => next.run(Request::from_parts(parts, body)).await,
        Err(error) => error.into_response(),
    }
}

async fn require_project(
    State(state): State<SystemState>,
    request: Request,
    next: Next,
) -> Response {
    let (mut parts, body) = request.into_parts();
    match state.access.project(&parts).await {
        Ok(scope) => {
            parts.extensions.insert(scope);
            next.run(Request::from_parts(parts, body)).await
        }
        Err(error) => error.into_response(),
    }
}

async fn get_server_settings(State(state): State<SystemState>) -> Json<ServerSettings> {
    Json(state.settings.settings().redacted())
}

async fn get_system_info(
    State(state): State<SystemState>,
    axum::Extension(scope): axum::Extension<RequestScope>,
) -> Result<Json<SystemInfoResponse>, SystemError> {
    let settings = state.settings.settings();
    let uptime = state
        .started_at
        .ok_or_else(|| SystemError::Resources("process start was not recorded".to_owned()))?
        .elapsed();
    Ok(Json(SystemInfoResponse {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        server_url: settings.server.web.url,
        git_sha: option_env!("SCARLETT_GIT_SHA").map(str::to_owned),
        build_date: option_env!("SCARLETT_BUILD_DATE").map(str::to_owned),
        profile: option_env!("SCARLETT_BUILD_PROFILE").map(str::to_owned),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        storage_engine: "postgres".to_owned(),
        storage_dir: settings.server.storage.root,
        uptime_secs: saturating_i64(uptime.as_secs()),
        runs: state.runs.counts(&scope).await?,
        sandbox_provider: settings.sandbox_provider,
    }))
}

async fn get_system_integrations(
    State(state): State<SystemState>,
) -> Result<Json<SystemIntegrationsResponse>, SystemError> {
    let settings = state.settings.settings();
    let vault = state.vault.snapshot().await?;
    let github = vault::github_status(&settings.server.integrations.github, &vault);
    let slack = vault::slack_status(&settings.server.integrations.slack, &vault);
    Ok(Json(SystemIntegrationsResponse {
        data: vec![github, slack],
    }))
}

async fn get_system_resources(
    State(state): State<SystemState>,
) -> Result<Json<SystemResourcesResponse>, SystemError> {
    let storage_root = state.settings.settings().server.storage.root;
    let (managed_bytes, reclaimable_bytes) = state
        .resources
        .managed_usage(state.runs.as_ref(), &storage_root)
        .await?;
    let sampler = Arc::clone(&state.resources);
    tokio::task::spawn_blocking(move || {
        sampler.sample(&storage_root, managed_bytes, reclaimable_bytes)
    })
    .await
    .map_err(|error| SystemError::Resources(error.to_string()))?
    .map(Json)
}

#[derive(Debug, Deserialize)]
struct DfParams {
    #[serde(default)]
    verbose: bool,
}

async fn get_system_df(
    State(state): State<SystemState>,
    axum::Extension(scope): axum::Extension<RequestScope>,
    axum::extract::Query(params): axum::extract::Query<DfParams>,
) -> Result<Json<DiskUsageResponse>, SystemError> {
    let root = state.settings.settings().server.storage.root;
    let (records, host, files) = tokio::try_join!(
        state.runs.list(&scope),
        state.runs.host_usage(),
        disk::measure(root),
    )?;
    disk::summarize(records, host, files, params.verbose).map(Json)
}

async fn get_system_repair_runs(
    State(state): State<SystemState>,
    axum::Extension(scope): axum::Extension<RequestScope>,
) -> Result<Json<SystemRepairRunsResponse>, SystemError> {
    let runs = state.runs.repair_issues(&scope).await?;
    let total_count = saturating_i64(runs.len());
    Ok(Json(SystemRepairRunsResponse { runs, total_count }))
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
    axum::Extension(scope): axum::Extension<RequestScope>,
    Json(body): Json<PruneRunsRequest>,
) -> Result<Json<PruneRunsResponse>, SystemError> {
    let plan = runs::plan_prune(state.runs.as_ref(), &scope, &body, Timestamp::now()).await?;
    let total_count = saturating_i64(plan.rows.len());
    let total_size_bytes = saturating_i64(plan.total_size_bytes);
    if body.dry_run {
        return Ok(Json(PruneRunsResponse {
            dry_run: true,
            runs: Some(plan.rows),
            total_count,
            total_size_bytes,
            deleted_count: 0,
            freed_bytes: 0,
        }));
    }
    let run_ids = plan
        .rows
        .iter()
        .map(|row| row.run_id.clone())
        .collect::<Vec<_>>();
    let deleted = state.runs.prune(&scope, &run_ids).await?;
    let deleted_count = saturating_i64(
        deleted
            .iter()
            .filter(|result| result.outcome == Deletion::Removed)
            .count(),
    );
    let freed_bytes = deleted
        .iter()
        .filter(|result| result.outcome == Deletion::Removed)
        .try_fold(0_u64, |total, result| {
            total
                .checked_add(result.size_bytes)
                .ok_or_else(|| SystemError::Store("freed byte count overflow".to_owned()))
        })?;
    Ok(Json(PruneRunsResponse {
        dry_run: false,
        runs: None,
        total_count,
        total_size_bytes,
        deleted_count,
        freed_bytes: saturating_i64(freed_bytes),
    }))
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
