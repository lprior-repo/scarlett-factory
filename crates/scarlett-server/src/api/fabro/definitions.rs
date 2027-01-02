use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use scarlett_runtime::api_runs::definitions::{
    self, AuthMethod, CreatedRun, DefinitionError, Principal, RunDefinitions, RunIntent, RunSize,
    RunStatus, RunUsage, Ulid, WorkflowSummary,
};
use scarlett_runtime::api_runs::PgRunDefinitions;
use scarlett_runtime::api_runs::versions::{
    self, MAX_VERSION_BYTES, ProjectScope, VersionError, WorkflowVersion,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::configuration::{
    ConfigurationError, Environment, McpServer, PgConfigurationStore, RunDefaults, Scope,
    SettingsHostProcessPolicy,
};
use crate::run_engine;
use uuid::Uuid;

#[path = "definitions-graph.rs"]
mod graph;
#[path = "definitions-manifest.rs"]
mod manifest;

pub use graph::{dot_response, graph_dot, graph_svg, svg_response};
pub use manifest::{
    ManifestGoal, ManifestTarget, ManifestWorkflow, PreflightCheck, PreflightCheckReport,
    PreflightDetail, PreflightResponse, PreflightSection, PreflightWorkflowSummary, RunManifest,
    ValidateResponse, WorkflowDiagnostic, is_dot_source, manifest_graph_path, manifest_summary,
    parse_manifest,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestAuthority {
    pub organization_id: String,
    pub project_id: Uuid,
    pub principal: Principal,
    pub can_register_versions: bool,
    pub can_manage_runs: bool,
}

impl RequestAuthority {
    pub fn scope(&self) -> ProjectScope {
        ProjectScope::new(self.organization_id.clone(), self.project_id)
    }
}

pub trait Authority: Send + Sync + 'static {
    fn authorize<'a>(
        &'a self,
        headers: &'a HeaderMap,
    ) -> Pin<Box<dyn Future<Output = Result<RequestAuthority, ApiError>> + Send + 'a>>;
}

#[derive(Clone)]
pub struct LocalAuthority {
    pool: PgPool,
}

impl LocalAuthority {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn parity_error(error: super::parity::ApiError) -> ApiError {
    match error {
        super::parity::ApiError::Http(error) => ApiError {
            status: error.status,
            code: error.code,
            detail: error.detail,
            request_id: Uuid::new_v4(),
        },
        super::parity::ApiError::Validation { issues, .. } => {
            let detail = issues
                .iter()
                .map(|issue| {
                    if issue.path.is_empty() {
                        issue.message.clone()
                    } else {
                        format!("{}: {}", issue.path.join("."), issue.message)
                    }
                })
                .collect::<Vec<_>>()
                .join("; ");
            ApiError {
                status: StatusCode::BAD_REQUEST,
                code: Some("validation_failed".to_owned()),
                detail,
                request_id: Uuid::new_v4(),
            }
        }
    }
}

impl Authority for LocalAuthority {
    fn authorize<'a>(
        &'a self,
        headers: &'a HeaderMap,
    ) -> Pin<Box<dyn Future<Output = Result<RequestAuthority, ApiError>> + Send + 'a>> {
        Box::pin(async move {
            let mut request = Request::builder()
                .uri("/")
                .body(Body::empty())
                .map_err(|error| {
                    ApiError::without_code(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
                })?;
            *request.headers_mut() = headers.clone();
            let (principal, scope) = super::parity::authorize_request(&self.pool, &request)
                .await
                .map_err(parity_error)?;
            let can_manage = principal.require_user().is_ok();
            let principal = Principal::user(
                principal.org_id().to_owned(),
                principal.user_id().to_owned(),
                principal.user_id().to_owned(),
                AuthMethod::DevToken,
            );
            Ok(RequestAuthority {
                organization_id: scope.org_id().to_owned(),
                project_id: scope.project_id(),
                principal,
                can_register_versions: can_manage,
                can_manage_runs: can_manage,
            })
        })
    }
}

#[must_use]
pub fn production_state(pool: PgPool) -> AppState {
    let local_enabled = SettingsHostProcessPolicy::from_environment().local_provider_enabled();
    AppState {
        runs: Arc::new(PgRunDefinitions::new(pool.clone())),
        authority: Arc::new(LocalAuthority::new(pool.clone())),
        configuration: Arc::new(PgConfigurationStore::new(pool.clone(), local_enabled)),
        pool,
    }
}

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub runs: Arc<dyn RunDefinitions>,
    pub authority: Arc<dyn Authority>,
    pub configuration: Arc<PgConfigurationStore>,
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: Option<String>,
    pub detail: String,
    pub request_id: Uuid,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            status,
            code: Some(code.to_owned()),
            detail: detail.into(),
            request_id: Uuid::new_v4(),
        }
    }

    pub fn without_code(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            code: None,
            detail: detail.into(),
            request_id: Uuid::new_v4(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let title = self.status.canonical_reason().unwrap_or("Error");
        let mut entry = json!({
            "status": self.status.as_str(),
            "title": title,
            "detail": self.detail,
        });
        if let Some(code) = self.code {
            entry["code"] = json!(code);
        }
        let body = json!({ "errors": [entry], "request_id": self.request_id });
        let mut response = (self.status, Json(body)).into_response();
        if let Ok(value) = HeaderValue::from_str(&self.request_id.to_string()) {
            response.headers_mut().insert("x-request-id", value);
        }
        response
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub struct WorkflowRef {
    pub slug: String,
    pub name: String,
    pub graph_name: String,
    pub node_count: i64,
    pub edge_count: i64,
}

#[derive(Serialize)]
pub struct RunOrigin {
    pub kind: &'static str,
}

#[derive(Serialize)]
pub struct RunLifecycle {
    pub status: RunStatus,
    pub approval: Option<ApprovalBody>,
    pub pending_control: Option<scarlett_runtime::api_runs::definitions::RunControlAction>,
    pub queue_position: Option<i64>,
    pub error: Option<RunErrorBody>,
    pub archived: bool,
    pub archived_at: Option<String>,
}

#[derive(Serialize)]
pub struct RunErrorBody {
    pub message: String,
}

#[derive(Serialize)]
pub struct ApprovalBody {
    pub state: scarlett_runtime::api_runs::definitions::RunApprovalState,
    pub requested_at: String,
    pub decided_at: Option<String>,
    pub denial_reason: Option<String>,
}

#[derive(Serialize)]
pub struct RunTimestamps {
    pub created_at: String,
    pub started_at: Option<String>,
    pub last_event_at: Option<String>,
    pub completed_at: Option<String>,
}

#[derive(Serialize)]
pub struct AskFabro {
    pub available: bool,
    pub unavailable_reason: Option<&'static str>,
    pub default_model: Option<String>,
}

#[derive(Serialize)]
pub struct RunLinks {
    pub web: Option<String>,
}

#[derive(Serialize)]
pub struct RunResponse {
    pub id: String,
    pub parent_id: Option<String>,
    pub children_count: u64,
    pub title: String,
    pub goal: String,
    pub workflow: WorkflowRef,
    pub automation: Option<scarlett_runtime::api_runs::definitions::AutomationRef>,
    pub repository: Option<scarlett_runtime::api_runs::definitions::RepositoryRef>,
    pub created_by: Principal,
    pub origin: RunOrigin,
    pub labels: BTreeMap<String, String>,
    pub lifecycle: RunLifecycle,
    pub sandbox: Option<Value>,
    pub models: Vec<scarlett_runtime::api_runs::definitions::RunModel>,
    pub source_directory: Option<String>,
    pub timestamps: RunTimestamps,
    pub timing: Option<scarlett_runtime::api_runs::definitions::RunTiming>,
    pub usage: RunUsage,
    pub size: RunSize,
    pub ask_fabro: AskFabro,
    pub diff: Option<Value>,
    pub pull_request: Option<Value>,
    pub current_question: Option<Value>,
    pub superseded_by: Option<String>,
    pub retried_from: Option<String>,
    pub links: RunLinks,
}

fn timestamp(seconds: i64) -> String {
    jiff::Timestamp::from_second(seconds)
        .map(|value| value.to_string())
        .unwrap_or_else(|_| seconds.to_string())
}

fn optional_timestamp(seconds: Option<i64>) -> Option<String> {
    seconds.map(timestamp)
}

impl RunResponse {
    pub fn from_run(run: &CreatedRun) -> Self {
        let approval = run.approval.as_ref().map(|approval| ApprovalBody {
            state: approval.state.clone(),
            requested_at: timestamp(approval.requested_at),
            decided_at: optional_timestamp(approval.decided_at),
            denial_reason: approval.denial_reason.clone(),
        });
        let lifecycle = RunLifecycle {
            status: run.status,
            approval,
            pending_control: run.pending_control,
            queue_position: run.queue_position,
            error: run.error.clone().map(|message| RunErrorBody { message }),
            archived: run.archived,
            archived_at: optional_timestamp(run.archived_at),
        };
        Self {
            id: run.id.to_string(),
            parent_id: run.parent_id.map(|id| id.to_string()),
            children_count: run.children_count,
            title: run.title.clone(),
            goal: run.goal.clone(),
            workflow: WorkflowRef {
                slug: run.workflow.slug.clone(),
                name: run.workflow.name.clone(),
                graph_name: run.workflow.graph_name.clone(),
                node_count: run.workflow.node_count,
                edge_count: run.workflow.edge_count,
            },
            automation: run.automation.clone(),
            repository: run.repository.clone(),
            created_by: run.created_by.clone(),
            origin: RunOrigin { kind: "api" },
            labels: run.labels.clone(),
            lifecycle,
            sandbox: run.sandbox.clone(),
            models: run.models.clone(),
            source_directory: run.source_directory.clone(),
            timestamps: RunTimestamps {
                created_at: timestamp(run.created_at),
                started_at: optional_timestamp(run.started_at),
                last_event_at: optional_timestamp(run.last_event_at),
                completed_at: optional_timestamp(run.completed_at),
            },
            timing: run.timing.clone(),
            usage: run.usage.clone(),
            size: run.size.clone(),
            ask_fabro: AskFabro {
                available: false,
                unavailable_reason: Some("no_sandbox"),
                default_model: None,
            },
            diff: run.diff.clone(),
            pull_request: run.pull_request.clone(),
            current_question: run.current_question.clone(),
            superseded_by: run.superseded_by.map(|id| id.to_string()),
            retried_from: run.retried_from.map(|id| id.to_string()),
            links: RunLinks {
                web: run.web_url.clone(),
            },
        }
    }
}

#[derive(Deserialize, Default)]
pub struct PageParams {
    #[serde(default)]
    pub page: PageInner,
}

#[derive(Deserialize, Default)]
pub struct PageInner {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

impl PageParams {
    fn limit(&self) -> usize {
        self.page.limit.unwrap_or(20).clamp(1, 100)
    }

    fn offset(&self) -> usize {
        self.page.offset.unwrap_or(0)
    }
}

fn version_error(error: VersionError) -> ApiError {
    match error {
        VersionError::TooLarge(_) => ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "workflow_version_too_large",
            "workflow version request exceeds 2 MiB",
        ),
        VersionError::DependencyNotFound(_)
        | VersionError::DependencyInvalid(_)
        | VersionError::DependencyCycle(_)
        | VersionError::DependencyClosureTooLarge => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workflow_version_dependency_not_found",
            error.to_string(),
        ),
        VersionError::NotFound(id) => ApiError::new(
            StatusCode::NOT_FOUND,
            "workflow_version_not_found",
            format!("workflow version `{id}` was not found"),
        ),
        VersionError::Database(_) => ApiError::without_code(
            StatusCode::INTERNAL_SERVER_ERROR,
            "workflow version store operation failed",
        ),
        other => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workflow_version_invalid",
            other.to_string(),
        ),
    }
}

fn configuration_error(error: ConfigurationError) -> ApiError {
    match error {
        ConfigurationError::RunEnvironment(_) => ApiError::new(
            StatusCode::NOT_FOUND,
            "environment_not_found",
            "Environment not found.",
        ),
        ConfigurationError::Store(_) => ApiError::without_code(
            StatusCode::INTERNAL_SERVER_ERROR,
            "run manifest settings store operation failed",
        ),
        other => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "run_compile_invalid",
            other.to_string(),
        ),
    }
}

#[derive(Serialize)]
struct ManifestConfigurationRef<'a> {
    id: &'a super::configuration::ConfigurationId,
    revision: &'a super::configuration::ConfigurationRevision,
}

#[derive(Serialize)]
struct ManifestSettings<'a> {
    environment: ManifestConfigurationRef<'a>,
    mcp_servers: Vec<ManifestConfigurationRef<'a>>,
}

fn selected_environment<'a>(
    defaults: &'a RunDefaults,
    requested_id: Option<&str>,
) -> Result<&'a Environment, ApiError> {
    let requested_id = requested_id.unwrap_or("default");
    defaults
        .environments
        .iter()
        .find(|environment| environment.id.as_str() == requested_id)
        .ok_or_else(|| {
            configuration_error(ConfigurationError::RunEnvironment(requested_id.to_owned()))
        })
}

fn manifest_snapshot(defaults: &RunDefaults, environment: &Environment) -> Result<Value, ApiError> {
    let snapshot = ManifestSettings {
        environment: ManifestConfigurationRef {
            id: &environment.id,
            revision: &environment.revision,
        },
        mcp_servers: defaults
            .mcp_servers
            .iter()
            .map(|server: &McpServer| ManifestConfigurationRef {
                id: &server.id,
                revision: &server.revision,
            })
            .collect(),
    };
    serde_json::to_value(snapshot).map_err(|error| {
        ApiError::without_code(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("run manifest settings could not be serialized: {error}"),
        )
    })
}

fn definition_error(error: DefinitionError) -> ApiError {
    match error {
        DefinitionError::Version(version) => match version {
            VersionError::NotFound(id) => ApiError::new(
                StatusCode::NOT_FOUND,
                "workflow_version_not_found",
                format!("workflow version `{id}` was not found"),
            ),
            VersionError::Database(_) => ApiError::without_code(
                StatusCode::INTERNAL_SERVER_ERROR,
                "workflow version store operation failed",
            ),
            other => ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "workflow_version_unusable",
                other.to_string(),
            ),
        },
        DefinitionError::NotFound(id) => ApiError::new(
            StatusCode::NOT_FOUND,
            "run_not_found",
            format!("run `{id}` was not found"),
        ),
        DefinitionError::WorkflowNotFound(name) => ApiError::new(
            StatusCode::NOT_FOUND,
            "workflow_not_found",
            format!("Workflow `{name}` not found."),
        ),
        DefinitionError::ParentNotFound(_) => {
            ApiError::without_code(StatusCode::NOT_FOUND, "Parent run not found.")
        }
        DefinitionError::InvalidParent(detail) => {
            ApiError::without_code(StatusCode::BAD_REQUEST, detail)
        }
        DefinitionError::InvalidTitle => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "run_intent_invalid",
            "run title must contain at most 100 characters and no control characters",
        ),
        DefinitionError::InvalidTarget => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "target_invalid",
            "invalid run target",
        ),
        DefinitionError::UnusableVersion(id, detail) => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "workflow_version_unusable",
            format!("workflow version `{id}` cannot be used for run creation: {detail}"),
        ),
        DefinitionError::AlreadyExists(id) => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "run_persistence_failed",
            format!("run `{id}` already has a stored definition"),
        ),
        DefinitionError::ParentNotFound(id) => ApiError::new(
            StatusCode::NOT_FOUND,
            "parent_run_not_found",
            format!("parent run `{id}` was not found"),
        ),
        DefinitionError::InvalidParent(detail) => ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "run_parent_invalid",
            format!("invalid parent link: {detail}"),
        ),
        DefinitionError::RunPort(detail) => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "run_persistence_failed",
            detail,
        ),
        DefinitionError::IntegrationUnavailable(detail) => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "integration_unavailable",
            detail,
        ),
        DefinitionError::Database(_) => {
            ApiError::without_code(StatusCode::INTERNAL_SERVER_ERROR, "run persistence failed")
        }
    }
}

async fn create_workflow_version(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let actor = state.authority.authorize(&headers).await?;
    if !actor.can_register_versions {
        return Err(ApiError::without_code(
            StatusCode::FORBIDDEN,
            "Access denied.",
        ));
    }
    if body.len() > MAX_VERSION_BYTES {
        return Err(ApiError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "workflow_version_too_large",
            "workflow version request exceeds 2 MiB",
        ));
    }
    let version: WorkflowVersion = match serde_json::from_slice(&body) {
        Ok(version) => version,
        Err(error) => {
            if serde_json::from_slice::<serde::de::IgnoredAny>(&body).is_err() {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_json",
                    error.to_string(),
                ));
            }
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "workflow_version_invalid",
                error.to_string(),
            ));
        }
    };
    let stored = versions::create(&state.pool, &actor.scope(), &version)
        .await
        .map_err(version_error)?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "workflow_version_id": stored.id.to_string() })),
    )
        .into_response())
}

async fn create_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    if let Some(reason) = run_engine::refusal() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "run_engine_unavailable",
            reason,
        ));
    }
    let actor = state.authority.authorize(&headers).await?;
    if !actor.can_manage_runs {
        return Err(ApiError::without_code(
            StatusCode::FORBIDDEN,
            "Access denied.",
        ));
    }
    let intent: RunIntent = match serde_json::from_slice(&body) {
        Ok(intent) => intent,
        Err(error) => {
            if let Err(malformed) = serde_json::from_slice::<serde::de::IgnoredAny>(&body) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_json",
                    malformed.to_string(),
                ));
            }
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "run_intent_invalid",
                error.to_string(),
            ));
        }
    };
    if let Err(error) = intent.target.validate() {
        return Err(definition_error(error));
    }
    let scope = actor.scope();
    let mut intent = intent;
    let mut transaction = state.pool.begin().await.map_err(|error| {
        ApiError::without_code(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("run manifest settings transaction failed: {error}"),
        )
    })?;
    let version = versions::get_on(&mut transaction, &scope, intent.workflow_version_id)
        .await
        .map_err(version_error)?;
    let defaults = state
        .configuration
        .resolve_run_defaults_for(
            Scope::new(scope.org().to_owned(), scope.project()),
            &mut transaction,
            intent.environment_id.as_deref(),
        )
        .await
        .map_err(configuration_error)?;
    let environment = selected_environment(&defaults, intent.environment_id.as_deref())?;
    intent.manifest_settings = Some(manifest_snapshot(&defaults, environment)?);
    state
        .configuration
        .record_run_revisions(
            Scope::new(scope.org().to_owned(), scope.project()),
            &mut transaction,
            environment,
            &defaults.mcp_servers,
        )
        .await
        .map_err(configuration_error)?;
    intent.environment_id = Some(
        intent
            .environment_id
            .clone()
            .unwrap_or_else(|| "default".to_owned()),
    );
    transaction.commit().await.map_err(|error| {
        ApiError::without_code(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("run manifest settings transaction failed: {error}"),
        )
    })?;
    let run = definitions::create_run_with_version(
        &state.pool,
        state.runs.as_ref(),
        &scope,
        intent,
        actor.principal,
        version,
    )
    .await
    .map_err(definition_error)?;
    Ok((StatusCode::CREATED, Json(RunResponse::from_run(&run))).into_response())
}

#[derive(Serialize)]
pub struct WorkflowListItem {
    pub name: String,
    pub slug: String,
    pub filename: String,
    pub workflow_version_id: String,
    pub last_run: Option<Value>,
    pub schedule: Option<Value>,
}

async fn list_workflows(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(page): Query<PageParams>,
) -> Result<Response, ApiError> {
    let actor = state.authority.authorize(&headers).await?;
    let (items, has_more) =
        definitions::workflows(&state.pool, &actor.scope(), page.limit(), page.offset())
            .await
            .map_err(definition_error)?;
    let data: Vec<_> = items
        .iter()
        .map(|item| WorkflowListItem {
            name: item.name.clone(),
            slug: item.slug.clone(),
            filename: item.filename.clone(),
            workflow_version_id: item.workflow_version_id.to_string(),
            last_run: None,
            schedule: None,
        })
        .collect();
    Ok(Json(json!({
        "data": data,
        "pagination": { "has_more": has_more },
    }))
    .into_response())
}

#[derive(Serialize)]
pub struct WorkflowSettings {
    pub project: Value,
    pub workflow: Value,
    pub environments: Value,
    pub run: Value,
}

#[derive(Serialize)]
pub struct WorkflowDetail {
    pub name: String,
    pub slug: String,
    pub description: String,
    pub filename: String,
    pub workflow_version_id: String,
    pub settings: WorkflowSettings,
    pub graph: String,
}

fn workflow_detail(summary: &WorkflowSummary) -> WorkflowDetail {
    WorkflowDetail {
        name: summary.name.clone(),
        slug: summary.slug.clone(),
        description: String::new(),
        filename: summary.filename.clone(),
        workflow_version_id: summary.workflow_version_id.to_string(),
        settings: WorkflowSettings {
            project: json!({}),
            workflow: json!({}),
            environments: json!({}),
            run: json!({}),
        },
        graph: summary.graph.clone(),
    }
}

async fn retrieve_workflow(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<Response, ApiError> {
    let actor = state.authority.authorize(&headers).await?;
    let summary = definitions::workflow(&state.pool, &actor.scope(), &name)
        .await
        .map_err(|error| match error {
            DefinitionError::WorkflowNotFound(_) => {
                ApiError::without_code(StatusCode::NOT_FOUND, "Workflow not found.")
            }
            other => definition_error(other),
        })?;
    Ok(Json(workflow_detail(&summary)).into_response())
}

async fn list_workflow_runs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Query(page): Query<PageParams>,
) -> Result<Response, ApiError> {
    let actor = state.authority.authorize(&headers).await?;
    let summary = definitions::workflow(&state.pool, &actor.scope(), &name)
        .await
        .map_err(|error| match error {
            DefinitionError::WorkflowNotFound(_) => {
                ApiError::without_code(StatusCode::NOT_FOUND, "Workflow not found.")
            }
            other => definition_error(other),
        })?;
    let (runs, has_more) = state
        .runs
        .runs(
            actor.scope(),
            summary.slug.clone(),
            page.limit(),
            page.offset(),
        )
        .await
        .map_err(definition_error)?;
    let data: Vec<_> = runs.iter().map(RunResponse::from_run).collect();
    Ok(Json(json!({
        "data": data,
        "meta": { "has_more": has_more },
    }))
    .into_response())
}

async fn validate_run_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    state.authority.authorize(&headers).await?;
    let manifest = parse_manifest(&body)?;
    let (summary, _) = manifest_summary(&manifest)?;
    let ok = !summary
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == "error");
    Ok(Json(ValidateResponse {
        ok,
        workflow: summary,
    })
    .into_response())
}

async fn run_preflight(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    state.authority.authorize(&headers).await?;
    let manifest = parse_manifest(&body)?;
    let (summary, graph) = manifest_summary(&manifest)?;
    let ok = !summary
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == "error");
    let mut details = graph
        .graph()
        .nodes
        .iter()
        .map(|node| PreflightDetail {
            text: format!("Node `{}` is present in the compiled graph", node.name),
            warn: false,
        })
        .collect::<Vec<_>>();
    details.extend(
        summary
            .diagnostics
            .iter()
            .map(|diagnostic| PreflightDetail {
                text: diagnostic.message.clone(),
                warn: diagnostic.severity == "warning",
            }),
    );
    Ok(Json(PreflightResponse {
        ok,
        workflow: summary,
        checks: PreflightCheckReport {
            title: "Run Preflight",
            sections: vec![PreflightSection {
                title: "Workflow",
                checks: vec![PreflightCheck {
                    name: "workflow",
                    status: if ok { "pass" } else { "error" },
                    summary: "Workflow compiled from Scarlett YAML".to_owned(),
                    details,
                    remediation: (!ok).then(|| {
                        "Resolve the reported workflow errors and submit the manifest again."
                            .to_owned()
                    }),
                }],
            }],
        },
    })
    .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderRequest {
    pub manifest: RunManifest,
    pub format: Option<RenderFormat>,
    pub direction: Option<RenderDirection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderFormat {
    Svg,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderDirection {
    Lr,
    Tb,
}

async fn render_workflow_graph(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    state.authority.authorize(&headers).await?;
    let request: RenderRequest = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(error) => {
            if let Err(malformed) = serde_json::from_slice::<serde::de::IgnoredAny>(&body) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_json",
                    malformed.to_string(),
                ));
            }
            return Err(ApiError::without_code(
                StatusCode::BAD_REQUEST,
                error.to_string(),
            ));
        }
    };
    let (summary, graph) = manifest_summary(&request.manifest)?;
    if summary
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == "error")
    {
        return Err(ApiError::without_code(
            StatusCode::BAD_REQUEST,
            "Validation failed",
        ));
    }
    let direction = match request.direction {
        Some(RenderDirection::Tb) => "TB",
        _ => "LR",
    };
    Ok(svg_response(graph_svg(
        graph.graph(),
        &summary.name,
        direction,
    )))
}

fn parse_run_id(text: &str) -> Result<Ulid, ApiError> {
    text.parse()
        .map_err(|_| ApiError::without_code(StatusCode::BAD_REQUEST, "Invalid run ID."))
}

#[derive(Deserialize, Default)]
pub struct GraphParams {
    pub direction: Option<String>,
}

async fn run_graph_source(
    state: &AppState,
    headers: &HeaderMap,
    id: &str,
) -> Result<(String, scarlett_flow::CheckedGraph), ApiError> {
    let actor = state.authority.authorize(headers).await?;
    let run_id = parse_run_id(id)?;
    let definition = definitions::get(&state.pool, &actor.scope(), run_id)
        .await
        .map_err(|error| match error {
            DefinitionError::NotFound(_) => {
                ApiError::without_code(StatusCode::NOT_FOUND, "Graph not found.")
            }
            other => definition_error(other),
        })?;
    let graph = scarlett_flow::yaml::load(&definition.source)
        .map_err(|_| ApiError::without_code(StatusCode::NOT_FOUND, "Graph not found."))?;
    let name = versions::workflow_name("workflow.yaml", &definition.source);
    Ok((name, graph))
}

async fn retrieve_run_graph(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Query<GraphParams>,
) -> Result<Response, ApiError> {
    let (name, graph) = run_graph_source(&state, &headers, &id).await?;
    let direction = params.direction.as_deref().unwrap_or("LR");
    Ok(svg_response(graph_svg(graph.graph(), &name, direction)))
}

async fn retrieve_run_graph_source(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let (name, graph) = run_graph_source(&state, &headers, &id).await?;
    Ok(dot_response(graph_dot(graph.graph(), &name, "LR")))
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/v1/workflow-versions", post(create_workflow_version))
        .route("/api/v1/runs", post(create_run))
        .route("/api/v1/preflight", post(run_preflight))
        .route("/api/v1/validate", post(validate_run_manifest))
        .route("/api/v1/graph/render", post(render_workflow_graph))
        .route("/api/v1/runs/{id}/graph", get(retrieve_run_graph))
        .route(
            "/api/v1/runs/{id}/graph/source",
            get(retrieve_run_graph_source),
        )
        .route("/api/v1/workflows", get(list_workflows))
        .route("/api/v1/workflows/{name}", get(retrieve_workflow))
        .route("/api/v1/workflows/{name}/runs", get(list_workflow_runs))
        .with_state(state)
}

#[cfg(test)]
#[path = "definitions-tests.rs"]
mod tests;
