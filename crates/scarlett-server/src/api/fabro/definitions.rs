use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use scarlett_runtime::api_runs::definitions::{
    self, CreatedRun, DefinitionError, Principal, RunDefinitions, RunIntent, RunSize, RunStatus,
    RunUsage, Ulid, WorkflowSummary,
};
use scarlett_runtime::api_runs::versions::{
    self, MAX_VERSION_BYTES, ProjectScope, VersionError, WorkflowVersion,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

// Route metadata for an OpenAPI document; no production caller generates one yet.
#[expect(dead_code, reason = "no production caller builds an OpenAPI document from ROUTES")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteMeta {
    pub method: &'static str,
    pub path: &'static str,
    pub operation_id: &'static str,
}

#[expect(dead_code, reason = "no production caller builds an OpenAPI document from ROUTES")]
pub const ROUTES: &[RouteMeta] = &[
    RouteMeta {
        method: "POST",
        path: "/api/v1/workflow-versions",
        operation_id: "createWorkflowVersion",
    },
    RouteMeta {
        method: "POST",
        path: "/api/v1/runs",
        operation_id: "createRun",
    },
    RouteMeta {
        method: "POST",
        path: "/api/v1/preflight",
        operation_id: "runPreflight",
    },
    RouteMeta {
        method: "POST",
        path: "/api/v1/validate",
        operation_id: "validateRunManifest",
    },
    RouteMeta {
        method: "POST",
        path: "/api/v1/graph/render",
        operation_id: "renderWorkflowGraph",
    },
    RouteMeta {
        method: "GET",
        path: "/api/v1/runs/{id}/graph",
        operation_id: "retrieveRunGraph",
    },
    RouteMeta {
        method: "GET",
        path: "/api/v1/runs/{id}/graph/source",
        operation_id: "retrieveRunGraphSource",
    },
    RouteMeta {
        method: "GET",
        path: "/api/v1/workflows",
        operation_id: "listWorkflows",
    },
    RouteMeta {
        method: "GET",
        path: "/api/v1/workflows/{name}",
        operation_id: "retrieveWorkflow",
    },
    RouteMeta {
        method: "GET",
        path: "/api/v1/workflows/{name}/runs",
        operation_id: "listWorkflowRuns",
    },
];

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
    fn authorize(&self, headers: &HeaderMap) -> Result<RequestAuthority, ApiError>;
}

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub runs: Arc<dyn RunDefinitions>,
    pub authority: Arc<dyn Authority>,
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

// Reserved for a future `has_more`/`total` envelope; no handler builds it yet.
#[expect(dead_code, reason = "no handler builds a PaginationMeta envelope yet")]
#[derive(Serialize)]
pub struct PaginationMeta {
    pub has_more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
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
        DefinitionError::RunPort(detail) => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "run_persistence_failed",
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
    let actor = state.authority.authorize(&headers)?;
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
    let actor = state.authority.authorize(&headers)?;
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
    let run = definitions::create_run(
        &state.pool,
        state.runs.as_ref(),
        &actor.scope(),
        intent,
        actor.principal.clone(),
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
    pub last_run: Option<Value>,
    pub schedule: Option<Value>,
}

async fn list_workflows(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(page): Query<PageParams>,
) -> Result<Response, ApiError> {
    let actor = state.authority.authorize(&headers)?;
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
    pub settings: WorkflowSettings,
    pub graph: String,
}

fn workflow_detail(summary: &WorkflowSummary) -> WorkflowDetail {
    WorkflowDetail {
        name: summary.name.clone(),
        slug: summary.slug.clone(),
        description: String::new(),
        filename: summary.filename.clone(),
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
    let actor = state.authority.authorize(&headers)?;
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
    let actor = state.authority.authorize(&headers)?;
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunManifest {
    pub version: u64,
    pub cwd: String,
    pub target: ManifestTarget,
    pub workflows: BTreeMap<String, ManifestWorkflow>,
    pub parent_id: Option<String>,
    pub title: Option<String>,
    pub goal: Option<ManifestGoal>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestTarget {
    pub path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestWorkflow {
    pub source: String,
    #[serde(default)]
    pub files: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestGoal {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

#[derive(Serialize)]
pub struct WorkflowDiagnostic {
    pub rule: String,
    pub severity: &'static str,
    pub message: String,
    pub node_id: Option<String>,
    pub edge: Option<[String; 2]>,
    pub fix: Option<String>,
    pub source_path: Option<String>,
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub span_start: Option<i64>,
    pub span_len: Option<i64>,
    pub related: Vec<Value>,
}

#[derive(Serialize)]
pub struct PreflightWorkflowSummary {
    pub name: String,
    pub graph_path: Option<String>,
    pub nodes: usize,
    pub edges: usize,
    pub goal: String,
    pub diagnostics: Vec<WorkflowDiagnostic>,
}

#[derive(Serialize)]
pub struct ValidateResponse {
    pub ok: bool,
    pub workflow: PreflightWorkflowSummary,
}

#[derive(Serialize)]
pub struct PreflightResponse {
    pub ok: bool,
    pub workflow: PreflightWorkflowSummary,
    pub checks: PreflightCheckReport,
}

#[derive(Serialize)]
pub struct PreflightCheckReport {
    pub title: &'static str,
    pub sections: Vec<PreflightSection>,
}

#[derive(Serialize)]
pub struct PreflightSection {
    pub title: &'static str,
    pub checks: Vec<PreflightCheck>,
}

#[derive(Serialize)]
pub struct PreflightCheck {
    pub name: &'static str,
    pub status: &'static str,
    pub summary: String,
    pub details: Vec<PreflightDetail>,
    pub remediation: Option<String>,
}

// Detail rows are not yet populated by `run_preflight`; kept for the response contract.
#[expect(dead_code, reason = "run_preflight does not populate detail rows yet")]
#[derive(Serialize)]
pub struct PreflightDetail {
    pub text: String,
    pub warn: bool,
}

fn is_dot_source(path: &str, source: &str) -> bool {
    let extension_dot = path.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("fabro")
            || extension.eq_ignore_ascii_case("dot")
            || extension.eq_ignore_ascii_case("gv")
    });
    let trimmed = source.trim_start();
    extension_dot
        || trimmed.starts_with("digraph ")
        || trimmed.starts_with("graph ")
        || trimmed.starts_with("strict digraph ")
        || trimmed.starts_with("strict graph ")
}

fn manifest_graph_path(manifest: &RunManifest) -> String {
    if std::path::Path::new(&manifest.target.path).is_absolute() {
        manifest.target.path.clone()
    } else {
        format!(
            "{}/{}",
            manifest.cwd.trim_end_matches('/'),
            manifest.target.path
        )
    }
}

fn manifest_summary(
    manifest: &RunManifest,
) -> Result<(PreflightWorkflowSummary, scarlett_flow::CheckedGraph), ApiError> {
    let workflow = manifest
        .workflows
        .get(&manifest.target.path)
        .ok_or_else(|| {
            ApiError::without_code(
                StatusCode::BAD_REQUEST,
                format!(
                    "workflow `{}` is not present in the manifest",
                    manifest.target.path
                ),
            )
        })?;
    if is_dot_source(&manifest.target.path, &workflow.source) {
        return Err(ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "dot_source_unsupported",
            "DOT workflow source is not supported; use Scarlett YAML",
        ));
    }
    let graph = scarlett_flow::yaml::load(&workflow.source)
        .map_err(|_| ApiError::without_code(StatusCode::BAD_REQUEST, "Validation failed"))?;
    let name = versions::workflow_name(&manifest.target.path, &workflow.source);
    let goal = manifest
        .goal
        .as_ref()
        .map(|goal| goal.text.clone())
        .unwrap_or_else(|| name.clone());
    let native = graph.graph();
    let diagnostics = graph
        .warnings()
        .iter()
        .map(|issue| {
            let node_id = issue.node.map(|node| {
                native
                    .nodes
                    .get(node.as_usize())
                    .map(|found| found.name.clone())
                    .unwrap_or_else(|| node.get().to_string())
            });
            WorkflowDiagnostic {
                rule: issue.code.to_owned(),
                severity: "warning",
                message: issue.code.to_owned(),
                node_id,
                edge: None,
                fix: None,
                source_path: Some(manifest.target.path.clone()),
                line: None,
                column: None,
                span_start: None,
                span_len: None,
                related: Vec::new(),
            }
        })
        .collect();
    Ok((
        PreflightWorkflowSummary {
            name,
            graph_path: Some(manifest_graph_path(manifest)),
            nodes: native.nodes.len(),
            edges: native.edges.len(),
            goal,
            diagnostics,
        },
        graph,
    ))
}

fn parse_manifest(body: &Bytes) -> Result<RunManifest, ApiError> {
    match serde_json::from_slice::<RunManifest>(body) {
        Ok(manifest) => Ok(manifest),
        Err(error) => {
            if let Err(malformed) = serde_json::from_slice::<serde::de::IgnoredAny>(body) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "invalid_json",
                    malformed.to_string(),
                ));
            }
            Err(ApiError::without_code(
                StatusCode::BAD_REQUEST,
                error.to_string(),
            ))
        }
    }
}

async fn validate_run_manifest(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    state.authority.authorize(&headers)?;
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
    state.authority.authorize(&headers)?;
    let manifest = parse_manifest(&body)?;
    let (summary, _) = manifest_summary(&manifest)?;
    let ok = !summary
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == "error");
    Ok(Json(PreflightResponse {
        ok,
        workflow: summary,
        checks: PreflightCheckReport {
            title: "Run Preflight",
            sections: vec![PreflightSection {
                title: "",
                checks: vec![PreflightCheck {
                    name: "workflow",
                    status: if ok { "pass" } else { "error" },
                    summary: "Workflow compiled from Scarlett YAML".to_owned(),
                    details: Vec::new(),
                    remediation: None,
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

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn escape_dot(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

fn graph_depths(graph: &scarlett_flow::graph::Graph) -> Vec<usize> {
    let mut depths = vec![0_usize; graph.nodes.len()];
    for _ in 0..graph.nodes.len() {
        let mut changed = false;
        for edge in &graph.edges {
            let from = edge.from.as_usize();
            let to = edge.to.as_usize();
            if from < depths.len() && to < depths.len() && depths[to] < depths[from] + 1 {
                depths[to] = depths[from] + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    depths
}

// Public rendering helper; `render_workflow_graph` currently emits SVG only.
#[expect(dead_code, reason = "render_workflow_graph emits SVG only; no DOT caller yet")]
pub fn graph_dot(graph: &scarlett_flow::graph::Graph, name: &str, direction: &str) -> String {
    let rank = match direction {
        "TB" | "BT" | "RL" => direction,
        _ => "LR",
    };
    let mut dot = format!("digraph {} {{\n  rankdir={rank};\n", escape_dot(name));
    for (index, node) in graph.nodes.iter().enumerate() {
        dot.push_str(&format!(
            "  n{index} [label=\"{}\"];\n",
            escape_dot(&node.name)
        ));
    }
    for edge in &graph.edges {
        dot.push_str(&format!(
            "  n{} -> n{};\n",
            edge.from.as_usize(),
            edge.to.as_usize()
        ));
    }
    dot.push_str("}\n");
    dot
}

pub fn graph_svg(graph: &scarlett_flow::graph::Graph, name: &str, direction: &str) -> String {
    let depths = graph_depths(graph);
    let horizontal = !matches!(direction, "TB" | "BT");
    let mut columns: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, depth) in depths.iter().enumerate() {
        columns.entry(*depth).or_default().push(index);
    }
    let mut positions = vec![(0.0_f64, 0.0_f64); graph.nodes.len()];
    for (column, (_, members)) in columns.iter().enumerate() {
        for (row, index) in members.iter().enumerate() {
            let primary = column as f64 * 220.0 + 60.0;
            let secondary = row as f64 * 90.0 + 60.0;
            positions[*index] = if horizontal {
                (primary, secondary)
            } else {
                (secondary, primary)
            };
        }
    }
    let width = columns.len() as f64 * 220.0 + 120.0;
    let height = columns.values().map(Vec::len).max().unwrap_or(1) as f64 * 90.0 + 120.0;
    let (width, height) = if horizontal {
        (width, height)
    } else {
        (height, width)
    };
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">\n<title>{}</title>\n",
        escape_xml(name)
    );
    for edge in &graph.edges {
        let from = edge.from.as_usize();
        let to = edge.to.as_usize();
        if from >= positions.len() || to >= positions.len() {
            continue;
        }
        svg.push_str(&format!(
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"#888\" marker-end=\"url(#arrow)\"/>\n",
            positions[from].0, positions[from].1, positions[to].0, positions[to].1
        ));
    }
    svg.push_str("<defs><marker id=\"arrow\" markerWidth=\"8\" markerHeight=\"8\" refX=\"7\" refY=\"3\" orient=\"auto\"><path d=\"M0,0 L0,6 L7,3 z\" fill=\"#888\"/></marker></defs>\n");
    for (index, node) in graph.nodes.iter().enumerate() {
        let (x, y) = positions[index];
        svg.push_str(&format!(
            "<g><rect x=\"{}\" y=\"{}\" width=\"140\" height=\"40\" rx=\"6\" fill=\"#fff\" stroke=\"#333\"/><text x=\"{}\" y=\"{}\" font-size=\"12\" text-anchor=\"middle\">{}</text></g>\n",
            x - 70.0,
            y - 20.0,
            x,
            y + 4.0,
            escape_xml(&node.name)
        ));
    }
    svg.push_str("</svg>\n");
    svg
}

fn svg_response(svg: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "image/svg+xml")],
        Body::from(svg),
    )
        .into_response()
}

async fn render_workflow_graph(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    state.authority.authorize(&headers)?;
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
) -> Result<String, ApiError> {
    let actor = state.authority.authorize(headers)?;
    let run_id = parse_run_id(id)?;
    let definition = definitions::get(&state.pool, &actor.scope(), run_id)
        .await
        .map_err(|error| match error {
            DefinitionError::NotFound(_) => {
                ApiError::without_code(StatusCode::NOT_FOUND, "Graph not found.")
            }
            other => definition_error(other),
        })?;
    Ok(definition.source)
}

async fn retrieve_run_graph(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(params): Query<GraphParams>,
) -> Result<Response, ApiError> {
    let source = run_graph_source(&state, &headers, &id).await?;
    let graph = scarlett_flow::yaml::load(&source)
        .map_err(|_| ApiError::without_code(StatusCode::NOT_FOUND, "Graph not found."))?;
    let name = versions::workflow_name("workflow.yaml", &source);
    let direction = params.direction.as_deref().unwrap_or("LR");
    Ok(svg_response(graph_svg(graph.graph(), &name, direction)))
}

async fn retrieve_run_graph_source(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let source = run_graph_source(&state, &headers, &id).await?;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/vnd.graphviz")],
        Body::from(source),
    )
        .into_response())
}

// SCAFFOLDING: this router has no production caller. Main must mount
// `units::fabro_definitions::router(state)` in the dev server's router and build
// `AppState { pool, runs, authority }` with a production `Authority` impl that
// derives `RequestAuthority` from the request headers. One expectation here
// covers the whole handler graph, because a dead root still counts as a use of
// everything it calls. It is cfg_attr'd to the non-test profile: tests do call
// `router`, so an unconditional `expect` would be unfulfilled under `--tests`,
// while in the bin profile it turns into a hard error once Main mounts it.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no production caller mounts the Fabro router yet")
)]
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
mod tests {
    use std::future::Future;
    use std::pin::Pin;

    use axum::body::to_bytes;
    use axum::http::Request;
    use scarlett_runtime::api_runs::definitions::{AuthMethod, CreatedRun, PreparedDefinition};
    use scarlett_runtime::api_runs::versions::WorkflowVersionId;
    use tower::ServiceExt;

    use super::*;

    fn test_principal() -> Principal {
        Principal::user(
            "https://issuer.example".to_owned(),
            "subject-1".to_owned(),
            "octocat".to_owned(),
            AuthMethod::Github,
        )
    }

    fn test_authority() -> RequestAuthority {
        RequestAuthority {
            organization_id: "org-1".to_owned(),
            project_id: Uuid::nil(),
            principal: test_principal(),
            can_register_versions: true,
            can_manage_runs: true,
        }
    }

    struct FakeAuthority;

    impl Authority for FakeAuthority {
        fn authorize(&self, _headers: &HeaderMap) -> Result<RequestAuthority, ApiError> {
            Ok(test_authority())
        }
    }

    struct FakeRuns {
        created: std::sync::Mutex<Vec<CreatedRun>>,
    }

    impl FakeRuns {
        fn new() -> Self {
            Self {
                created: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl RunDefinitions for FakeRuns {
        fn create<'a>(
            &'a self,
            scope: ProjectScope,
            definition: PreparedDefinition,
            _intent: RunIntent,
            principal: Principal,
        ) -> Pin<Box<dyn Future<Output = Result<CreatedRun, DefinitionError>> + Send + 'a>>
        {
            Box::pin(async move {
                let _ = scope;
                let run = CreatedRun::submitted(&definition, principal, 1_700_000_000);
                self.created.lock().unwrap().push(run.clone());
                Ok(run)
            })
        }

        fn runs<'a>(
            &'a self,
            _scope: ProjectScope,
            _workflow_slug: String,
            _limit: usize,
            _offset: usize,
        ) -> Pin<
            Box<dyn Future<Output = Result<(Vec<CreatedRun>, bool), DefinitionError>> + Send + 'a>,
        > {
            Box::pin(async move { Ok((self.created.lock().unwrap().clone(), false)) })
        }
    }

    fn lazy_pool() -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://localhost/scarlett_test")
            .unwrap()
    }

    // Serializes the idempotent DDL so parallel tests cannot race each other.
    static MIGRATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn db_pool() -> PgPool {
        let _migration = MIGRATION.lock().await;
        let url = std::env::var("SCARLETT_PG_TEST_URL").expect("SCARLETT_PG_TEST_URL is required");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect(&url)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../../../../../migrations/0120-api-workflow-versions.sql"
        ))
        .execute(&pool)
        .await
        .unwrap();
        pool
    }

    fn app(pool: PgPool) -> Router {
        router(AppState {
            pool,
            runs: Arc::new(FakeRuns::new()),
            authority: Arc::new(FakeAuthority),
        })
    }

    async fn send(
        app: Router,
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, HeaderMap, Bytes) {
        let mut builder = Request::builder().method(method).uri(uri);
        if body.is_some() {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
        }
        let request = builder
            .body(Body::from(
                body.map(|value| value.to_string()).unwrap_or_default(),
            ))
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
            .await
            .unwrap();
        (status, headers, bytes)
    }

    fn valid_yaml() -> &'static str {
        "version: scarlett/v1\nname: example\nwhen:\n  manual: {}\nsteps:\n  - id: start\n    step: noop\n"
    }

    fn manifest(source: &str) -> serde_json::Value {
        serde_json::json!({
            "version": 1,
            "cwd": "/work",
            "target": { "path": "workflow.yaml" },
            "workflows": {
                "workflow.yaml": { "source": source, "files": {} }
            },
            "parent_id": null,
            "title": null,
            "goal": null
        })
    }

    #[tokio::test]
    async fn malformed_json_is_bad_request() {
        let request = Request::builder()
            .method("POST")
            .uri("/api/v1/runs")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{"))
            .unwrap();
        let response = app(lazy_pool()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["errors"][0]["code"], "invalid_json");
        assert!(body["request_id"].is_string());
    }

    #[tokio::test]
    async fn valid_json_with_wrong_shape_is_unprocessable() {
        let (status, _, bytes) = send(
            app(lazy_pool()),
            "POST",
            "/api/v1/workflow-versions",
            Some(json!({ "entrypoint": 7 })),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["errors"][0]["code"], "workflow_version_invalid");
    }

    #[tokio::test]
    async fn dot_source_is_refused_with_typed_error() {
        let (status, _, bytes) = send(
            app(lazy_pool()),
            "POST",
            "/api/v1/validate",
            Some(manifest("digraph { a -> b }")),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["errors"][0]["code"], "dot_source_unsupported");
    }

    #[tokio::test]
    async fn invalid_yaml_is_validation_failure() {
        let (status, _, bytes) = send(
            app(lazy_pool()),
            "POST",
            "/api/v1/validate",
            Some(manifest("nodes: [not valid")),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["errors"][0]["detail"], "Validation failed");
    }

    #[tokio::test]
    async fn validate_response_has_no_checks_field() {
        let (status, _, bytes) = send(
            app(lazy_pool()),
            "POST",
            "/api/v1/validate",
            Some(manifest(valid_yaml())),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body.get("checks").is_none());
        assert_eq!(body["ok"], true);
        assert_eq!(body["workflow"]["name"], "example");
        assert!(body["workflow"]["nodes"].is_number());
    }

    #[tokio::test]
    async fn preflight_response_includes_checks_report() {
        let (status, _, bytes) = send(
            app(lazy_pool()),
            "POST",
            "/api/v1/preflight",
            Some(manifest(valid_yaml())),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(body["checks"]["title"], "Run Preflight");
        assert!(body["checks"]["sections"].is_array());
    }

    #[tokio::test]
    async fn render_returns_svg_content_type() {
        let (status, headers, bytes) = send(
            app(lazy_pool()),
            "POST",
            "/api/v1/graph/render",
            Some(json!({
                "manifest": manifest(valid_yaml()),
                "format": "svg",
                "direction": "lr"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(header::CONTENT_TYPE).unwrap(), "image/svg+xml");
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(text.starts_with("<svg"));
        assert!(text.contains("<text"));
    }

    #[tokio::test]
    async fn graph_source_rejects_malformed_run_id() {
        let (status, _, bytes) = send(
            app(lazy_pool()),
            "GET",
            "/api/v1/runs/not-a-run/graph/source",
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["errors"][0]["detail"], "Invalid run ID.");
    }

    #[tokio::test]
    async fn run_response_serializes_fabro_shape() {
        let definition = PreparedDefinition {
            run_id: Ulid(ulid::Ulid::new()),
            workflow_version_id: WorkflowVersionId::from_bytes(b"unknown-version"),
            workflow_name: "Deploy".to_owned(),
            workflow_slug: "deploy".to_owned(),
            entrypoint: "workflow.yaml".to_owned(),
            source: valid_yaml().to_owned(),
            graph_name: "deploy".to_owned(),
            node_count: 1,
            edge_count: 0,
            title: "Deploy service".to_owned(),
            goal: "ship it".to_owned(),
            target: scarlett_runtime::api_runs::definitions::RunTarget::None {},
            environment_id: "default".to_owned(),
            parent_id: None,
            labels: BTreeMap::new(),
        };
        let run = CreatedRun::submitted(&definition, test_principal(), 1_700_000_000);
        let body = serde_json::to_value(RunResponse::from_run(&run)).unwrap();
        assert_eq!(body["title"], "Deploy service");
        assert_eq!(body["lifecycle"]["status"]["kind"], "submitted");
        assert_eq!(body["created_by"]["kind"], "user");
        assert_eq!(body["created_by"]["login"], "octocat");
        assert_eq!(body["workflow"]["slug"], "deploy");
        assert_eq!(body["workflow"]["node_count"], 1);
        assert_eq!(body["ask_fabro"]["available"], false);
        assert_eq!(body["ask_fabro"]["unavailable_reason"], "no_sandbox");
        assert_eq!(body["origin"]["kind"], "api");
        assert!(body["timestamps"]["created_at"].is_string());
        assert!(body["timestamps"]["started_at"].is_null());
        assert_eq!(body["size"], "S");
    }

    #[tokio::test]
    async fn db_create_run_returns_created_with_submitted_status() {
        let pool = db_pool().await;
        let authority = test_authority();
        let scope = authority.scope();
        let version = WorkflowVersion {
            entrypoint: "workflow.yaml".to_owned(),
            files: BTreeMap::from([("workflow.yaml".to_owned(), valid_yaml().to_owned())]),
            workflow_dependencies: BTreeMap::new(),
        };
        let stored = versions::create(&pool, &scope, &version).await.unwrap();
        let intent = RunIntent {
            workflow_version_id: stored.id,
            target: scarlett_runtime::api_runs::definitions::RunTarget::None {},
            args: Default::default(),
            environment_id: None,
            parent_id: None,
            title: Some("  Deploy service  ".to_owned()),
            goal: None,
        };
        let body = serde_json::to_value(&intent).unwrap();
        let (status, _, bytes) = send(app(pool), "POST", "/api/v1/runs", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["title"], "Deploy service");
        assert_eq!(body["lifecycle"]["status"]["kind"], "submitted");
        assert_eq!(body["created_by"]["kind"], "user");
        assert_eq!(body["workflow"]["slug"], "example");
    }

    #[tokio::test]
    async fn db_unknown_version_is_not_found() {
        let pool = db_pool().await;
        let intent = RunIntent {
            workflow_version_id: WorkflowVersionId::from_bytes(b"unknown-version"),
            target: scarlett_runtime::api_runs::definitions::RunTarget::None {},
            args: Default::default(),
            environment_id: None,
            parent_id: None,
            title: None,
            goal: None,
        };
        let (status, _, bytes) = send(
            app(pool),
            "POST",
            "/api/v1/runs",
            Some(serde_json::to_value(&intent).unwrap()),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["errors"][0]["code"], "workflow_version_not_found");
    }

    #[tokio::test]
    async fn db_workflow_version_create_is_idempotent() {
        let pool = db_pool().await;
        let version = json!({
            "entrypoint": "workflow.yaml",
            "files": { "workflow.yaml": valid_yaml() },
            "workflow_dependencies": {}
        });
        let (first_status, _, first_bytes) = send(
            app(pool.clone()),
            "POST",
            "/api/v1/workflow-versions",
            Some(version.clone()),
        )
        .await;
        assert_eq!(first_status, StatusCode::CREATED);
        let first: Value = serde_json::from_slice(&first_bytes).unwrap();
        let (second_status, _, second_bytes) = send(
            app(pool),
            "POST",
            "/api/v1/workflow-versions",
            Some(version),
        )
        .await;
        assert_eq!(second_status, StatusCode::CREATED);
        let second: Value = serde_json::from_slice(&second_bytes).unwrap();
        assert_eq!(first["workflow_version_id"], second["workflow_version_id"]);
    }
}
