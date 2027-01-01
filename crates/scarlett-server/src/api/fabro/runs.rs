#[path = "runs/codec.rs"]
mod codec;
#[path = "runs/error.rs"]
mod error;
#[path = "runs/port.rs"]
pub mod port;
#[path = "runs/shape.rs"]
mod shape;

use std::collections::HashSet;
use std::str::FromStr;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, Query, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};

pub use codec::{InvalidRunId, RunId};
pub use error::{ApiError, ErrorResponseEntry};
pub use port::{
    ArchiveOutcome, BoardColumn, Deletion, Direction, Identity, ListPage, ListQuery, RunStore,
    Sort, StoreError,
};
pub use shape::{run_json, FailureReason, RunRecord, RunStatus};

const MAX_BATCH_RUN_IDS: usize = 250;
const MAX_PAGE_OFFSET: u32 = 1_000_000;
const MAX_TITLE_CHARS: usize = 100;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability {
    User,
    RunTools,
    RunTarget(RunId),
}

pub trait Authorizer: Send + Sync {
    fn authorize(&self, capability: Capability) -> Result<(), ApiError>;
}

pub struct AllowAll;

impl Authorizer for AllowAll {
    fn authorize(&self, _capability: Capability) -> Result<(), ApiError> {
        Ok(())
    }
}

#[derive(Clone)]
pub struct RunsState {
    pub store: Arc<dyn RunStore>,
    pub authorizer: Arc<dyn Authorizer>,
}

pub struct Project(pub String);

impl From<String> for Project {
    fn from(project: String) -> Self {
        Self(project)
    }
}

const PROJECT_HEADER: &str = "x-scarlett-project";

impl<S: Send + Sync> FromRequestParts<S> for Project {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        parts.headers.get(PROJECT_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(|project| Self(project.to_string()))
            .ok_or_else(|| ApiError::bad_request("X-Scarlett-Project header is required."))
    }
}

fn resolve_project(state: &RunsState, project: &Project) -> Result<(), ApiError> {
    if !state.store.project_exists(&project.0) {
        return Err(ApiError::not_found("Project not found."));
    }
    Ok(())
}

pub fn router(state: RunsState) -> Router {
    Router::new()
        .route("/runs", get(list_runs))
        .route("/runs/resolve", get(resolve_run))
        .route("/runs/archive", post(batch_archive))
        .route("/runs/unarchive", post(batch_unarchive))
        .route("/runs/delete", post(batch_delete))
        .route("/runs/{id}", get(retrieve_run).patch(update_run).delete(delete_run))
        .route("/runs/{id}/parent", put(link_parent).delete(unlink_parent))
        .route("/runs/{id}/archive", post(archive_run))
        .route("/runs/{id}/unarchive", post(unarchive_run))
        .route("/runs/{id}/settings", get(run_settings))
        .with_state(state)
}

pub fn route_metadata() -> &'static [(&'static str, &'static str)] {
    &[
        ("GET", "/api/v1/runs"),
        ("GET", "/api/v1/runs/resolve"),
        ("GET", "/api/v1/runs/{id}"),
        ("PATCH", "/api/v1/runs/{id}"),
        ("DELETE", "/api/v1/runs/{id}"),
        ("PUT", "/api/v1/runs/{id}/parent"),
        ("DELETE", "/api/v1/runs/{id}/parent"),
        ("POST", "/api/v1/runs/{id}/archive"),
        ("POST", "/api/v1/runs/{id}/unarchive"),
        ("POST", "/api/v1/runs/archive"),
        ("POST", "/api/v1/runs/unarchive"),
        ("POST", "/api/v1/runs/delete"),
        ("GET", "/api/v1/runs/{id}/settings"),
    ]
}

fn parse_path_id(raw: &str) -> Result<RunId, ApiError> {
    RunId::from_str(raw).map_err(|_| ApiError::bad_request("Invalid run ID."))
}

fn store_error(error: StoreError) -> ApiError {
    match error {
        StoreError::NotFound => ApiError::not_found("Run not found."),
        StoreError::ParentNotFound => ApiError::not_found("Parent run not found."),
        StoreError::Cycle => ApiError::bad_request("Parent link would create a cycle."),
        StoreError::SelfParent => ApiError::bad_request("A run cannot be its own parent."),
        StoreError::Active => ApiError::conflict("run is not in a terminal state"),
        StoreError::HasChildren => ApiError::conflict("run has engine children"),
        StoreError::Releasing => ApiError::conflict("run sandbox is still being released"),
        StoreError::Database => ApiError::internal("run store failed"),
    }
}

async fn body_of(run: &RunRecord, state: &RunsState, project: &Project) -> Result<Value, ApiError> {
    let children = state.store.children_count(&project.0, run.id).await.map_err(store_error)?;
    Ok(shape::without_parent_id(run_json(run, children)))
}

async fn run_response(state: &RunsState, run: RunRecord, project: &Project) -> Response {
    match body_of(&run, state, project).await {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(error) => error.into_response(),
    }
}

fn parse_sort(text: &str) -> Option<Sort> {
    Some(match text {
        "created_at" => Sort::CreatedAt,
        "updated_at" => Sort::UpdatedAt,
        "status" => Sort::Status,
        "elapsed" => Sort::Elapsed,
        "repo" => Sort::Repo,
        "title" => Sort::Title,
        "workflow" => Sort::Workflow,
        "changes" => Sort::Changes,
        "size" => Sort::Size,
        _ => return None,
    })
}

fn parse_list_query(raw: Option<&str>) -> Result<ListQuery, ApiError> {
    let mut query = ListQuery { limit: 20, offset: 0, ..ListQuery::default() };
    let Some(raw) = raw else {
        return Ok(query);
    };
    for (key, value) in form_urlencoded::parse(raw.as_bytes()) {
        match key.as_ref() {
            "page[limit]" => {
                let parsed = value.parse::<u32>().map_err(|_| ApiError::bad_request("invalid page[limit]"))?;
                query.limit = parsed.clamp(1, 100) as usize;
            }
            "page[offset]" => {
                let parsed = value.parse::<u32>().map_err(|_| ApiError::bad_request("invalid page[offset]"))?;
                query.offset = parsed.min(MAX_PAGE_OFFSET) as usize;
            }
            "include_archived" => {
                query.include_archived = match value.as_ref() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(ApiError::bad_request("invalid include_archived")),
                };
            }
            "parent_id" => {
                query.parent_id = Some(RunId::from_str(&value).map_err(|_| ApiError::bad_request("invalid parent_id"))?);
            }
            "status" => {
                let column = BoardColumn::parse(&value).ok_or_else(|| ApiError::bad_request("invalid status"))?;
                query.columns.push(column);
            }
            "sort" => {
                query.sort = Some(parse_sort(&value).ok_or_else(|| ApiError::bad_request("invalid sort"))?);
            }
            "direction" => {
                query.direction = match value.as_ref() {
                    "asc" => Direction::Asc,
                    "desc" => Direction::Desc,
                    _ => return Err(ApiError::bad_request("invalid direction")),
                };
            }
            _ => {}
        }
    }
    Ok(query)
}

async fn list_runs(State(state): State<RunsState>, project: Project, RawQuery(raw): RawQuery) -> Response {
    if let Err(error) = state.authorizer.authorize(Capability::RunTools) {
        return error.into_response();
    }
    if let Err(error) = resolve_project(&state, &project) {
        return error.into_response();
    }
    let query = match parse_list_query(raw.as_deref()) {
        Ok(query) => query,
        Err(error) => return error.into_response(),
    };
    let page = match state.store.list(&project.0, &query).await {
        Ok(page) => page,
        Err(error) => return store_error(error).into_response(),
    };
    let mut data = Vec::with_capacity(page.runs.len());
    for run in &page.runs {
        let children = page.children.iter().find(|(id, _)| *id == run.id).map_or(0, |(_, count)| *count);
        data.push(shape::without_parent_id(run_json(run, children)));
    }
    let consumed = (query.offset + page.runs.len()) as u64;
    let has_more = !page.runs.is_empty() && consumed < page.total;
    let body = shape::PageBody {
        data,
        meta: shape::PageMeta { has_more, total: page.total },
    };
    (StatusCode::OK, Json(body)).into_response()
}

#[derive(Debug, Deserialize)]
struct ResolveParams {
    selector: String,
}

fn collapse_separators(value: &str) -> String {
    value.chars().filter(|c| *c != '-' && *c != '_').collect()
}

fn resolve_selector(identities: &[Identity], selector: &str) -> Result<RunId, ApiError> {
    let selector = selector.trim();
    if selector.is_empty() {
        return Err(ApiError::bad_request("Run selector must not be empty."));
    }
    let id_matches: Vec<&Identity> = identities
        .iter()
        .filter(|run| run.id.to_string().starts_with(selector))
        .collect();
    match id_matches.len() {
        1 => return Ok(id_matches[0].id),
        count if count > 1 => {
            let matches = id_matches
                .iter()
                .map(|run| {
                    let workflow = run.workflow_name.clone().or_else(|| run.workflow_slug.clone()).unwrap_or_else(|| "-".to_string());
                    let origin = run.repository_origin_url.clone().unwrap_or_else(|| "-".to_string());
                    format!(
                        "{} created_at={} workflow={} origin={}",
                        run.id,
                        run.id.created_at().to_rfc3339(),
                        workflow,
                        origin
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            return Err(ApiError::bad_request(format!(
                "Ambiguous prefix '{selector}': {count} runs match: {matches}"
            )));
        }
        _ => {}
    }
    let slug_matches: Vec<&Identity> = identities
        .iter()
        .filter(|run| run.workflow_slug.as_ref().is_some_and(|slug| slug.eq_ignore_ascii_case(selector)))
        .collect();
    if let Some(best) = slug_matches.iter().max_by_key(|run| run.id) {
        return Ok(best.id);
    }
    let lower = selector.to_lowercase();
    let collapsed = collapse_separators(&lower);
    identities
        .iter()
        .filter(|run| {
            run.workflow_name.as_ref().is_some_and(|name| {
                let name_lower = name.to_lowercase();
                name_lower.contains(&lower) || collapse_separators(&name_lower).contains(&collapsed)
            })
        })
        .max_by_key(|run| run.id)
        .map(|run| run.id)
        .ok_or_else(|| {
            ApiError::not_found(format!(
                "No run found matching '{selector}' (tried run ID prefix and workflow name)"
            ))
        })
}

async fn resolve_run(
    State(state): State<RunsState>,
    project: Project,
    Query(params): Query<ResolveParams>,
) -> Response {
    if let Err(error) = state.authorizer.authorize(Capability::RunTools) {
        return error.into_response();
    }
    if let Err(error) = resolve_project(&state, &project) {
        return error.into_response();
    }
    let identities = match state.store.identities(&project.0).await {
        Ok(identities) => identities,
        Err(error) => return store_error(error).into_response(),
    };
    let id = match resolve_selector(&identities, &params.selector) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    match state.store.get(&project.0, id).await {
        Ok(Some(run)) => run_response(&state, run, &project).await,
        Ok(None) => ApiError::not_found("Run not found.").into_response(),
        Err(error) => store_error(error).into_response(),
    }
}

async fn retrieve_run(State(state): State<RunsState>, project: Project, Path(raw): Path<String>) -> Response {
    let id = match parse_path_id(&raw) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    if let Err(error) = state.authorizer.authorize(Capability::RunTarget(id)) {
        return error.into_response();
    }
    if let Err(error) = resolve_project(&state, &project) {
        return error.into_response();
    }
    match state.store.get(&project.0, id).await {
        Ok(Some(run)) => run_response(&state, run, &project).await,
        Ok(None) => ApiError::not_found("Run not found.").into_response(),
        Err(error) => store_error(error).into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct UpdateRunRequest {
    title: String,
}

fn normalize_title(title: &str) -> Result<String, ApiError> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(ApiError::bad_request("run title must not be blank"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ApiError::bad_request("run title must be a single line"));
    }
    if trimmed.chars().count() > MAX_TITLE_CHARS {
        return Err(ApiError::bad_request("run title must be at most 100 characters"));
    }
    Ok(trimmed.to_string())
}

async fn update_run(
    State(state): State<RunsState>,
    project: Project,
    Path(raw): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(error) = state.authorizer.authorize(Capability::User) {
        return error.into_response();
    }
    if let Err(error) = resolve_project(&state, &project) {
        return error.into_response();
    }
    let id = match parse_path_id(&raw) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    let request = match serde_json::from_slice::<UpdateRunRequest>(&body) {
        Ok(request) => request,
        Err(error) => return ApiError::bad_request(error.to_string()).into_response(),
    };
    let title = match normalize_title(&request.title) {
        Ok(title) => title,
        Err(error) => return error.into_response(),
    };
    match state.store.set_title(&project.0, id, &title).await {
        Ok(run) => run_response(&state, run, &project).await,
        Err(error) => store_error(error).into_response(),
    }
}

#[derive(Debug, Default, Deserialize)]
struct DeleteParams {
    #[serde(default)]
    force: bool,
}

fn delete_conflict(run: &RunRecord, error: StoreError) -> ApiError {
    match error {
        StoreError::Active => ApiError::conflict(format!(
            "cannot remove active run {} (status: {}, use force=true or --force to force)",
            &run.id.to_string()[..12],
            run.status.display_text()
        )),
        StoreError::HasChildren => ApiError::conflict(format!(
            "cannot remove run {} while it has engine children",
            run.id
        )),
        other => store_error(other),
    }
}

async fn delete_one(state: &RunsState, project: &Project, id: RunId, force: bool) -> Result<Deletion, ApiError> {
    let run = state.store.get(&project.0, id).await.map_err(store_error)?;
    match state.store.delete(&project.0, id, force).await {
        Ok(deletion) => Ok(deletion),
        Err(error @ (StoreError::Active | StoreError::HasChildren)) => match run {
            Some(run) => Err(delete_conflict(&run, error)),
            None => Ok(Deletion::AlreadyAbsent),
        },
        Err(error) => Err(store_error(error)),
    }
}

async fn delete_run(
    State(state): State<RunsState>,
    project: Project,
    Path(raw): Path<String>,
    Query(params): Query<DeleteParams>,
) -> Response {
    if let Err(error) = state.authorizer.authorize(Capability::User) {
        return error.into_response();
    }
    if let Err(error) = resolve_project(&state, &project) {
        return error.into_response();
    }
    let id = match parse_path_id(&raw) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    match delete_one(&state, &project, id, params.force).await {
        Ok(Deletion::Deleted | Deletion::AlreadyAbsent) => StatusCode::NO_CONTENT.into_response(),
        Ok(Deletion::Releasing) => ApiError::conflict("run sandbox is still being released").into_response(),
        Err(error) => error.into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct UpdateParentRequest {
    parent_id: String,
}

async fn link_parent(
    State(state): State<RunsState>,
    project: Project,
    Path(raw): Path<String>,
    Json(request): Json<UpdateParentRequest>,
) -> Response {
    let id = match parse_path_id(&raw) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    if let Err(error) = state.authorizer.authorize(Capability::RunTarget(id)) {
        return error.into_response();
    }
    if let Err(error) = resolve_project(&state, &project) {
        return error.into_response();
    }
    let parent = match RunId::from_str(&request.parent_id) {
        Ok(parent) => parent,
        Err(error) => {
            return ApiError::bad_request(format!("invalid parent run ID: {error}")).into_response()
        }
    };
    match state.store.link_parent(&project.0, id, parent).await {
        Ok(run) => run_response(&state, run, &project).await,
        Err(error) => store_error(error).into_response(),
    }
}

async fn unlink_parent(State(state): State<RunsState>, project: Project, Path(raw): Path<String>) -> Response {
    let id = match parse_path_id(&raw) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    if let Err(error) = state.authorizer.authorize(Capability::RunTarget(id)) {
        return error.into_response();
    }
    if let Err(error) = resolve_project(&state, &project) {
        return error.into_response();
    }
    match state.store.unlink_parent(&project.0, id).await {
        Ok(run) => run_response(&state, run, &project).await,
        Err(error) => store_error(error).into_response(),
    }
}

#[derive(Clone, Copy)]
enum ArchiveAction {
    Archive,
    Unarchive,
}

fn archive_conflict(run: &RunRecord, action: ArchiveAction) -> ApiError {
    let status = run.status.display_text();
    match action {
        ArchiveAction::Archive => ApiError::conflict(format!(
            "run {} must be terminal (succeeded, failed, or dead) to archive; current status is {status}",
            run.id
        )),
        ArchiveAction::Unarchive => ApiError::conflict(format!(
            "run {run_id} is not archived (status: {status}); nothing to unarchive",
            run_id = run.id
        )),
    }
}

async fn archive_one(
    state: &RunsState,
    project: &Project,
    id: RunId,
    action: ArchiveAction,
) -> Result<(ArchiveOutcome, RunRecord), ApiError> {
    let result = match action {
        ArchiveAction::Archive => state.store.archive(&project.0, id).await,
        ArchiveAction::Unarchive => state.store.unarchive(&project.0, id).await,
    };
    match result {
        Ok(outcome) => Ok(outcome),
        Err(StoreError::Active) => {
            let run = state.store.get(&project.0, id).await.map_err(store_error)?;
            match run {
                Some(run) => Err(archive_conflict(&run, action)),
                None => Err(ApiError::not_found("Run not found.")),
            }
        }
        Err(error) => Err(store_error(error)),
    }
}

async fn archive_run(State(state): State<RunsState>, project: Project, Path(raw): Path<String>) -> Response {
    single_archive(state, raw, ArchiveAction::Archive, &project).await
}

async fn unarchive_run(State(state): State<RunsState>, project: Project, Path(raw): Path<String>) -> Response {
    single_archive(state, raw, ArchiveAction::Unarchive, &project).await
}

async fn single_archive(state: RunsState, raw: String, action: ArchiveAction, project: &Project) -> Response {
    let id = match parse_path_id(&raw) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    if let Err(error) = state.authorizer.authorize(Capability::RunTarget(id)) {
        return error.into_response();
    }
    match archive_one(&state, &project, id, action).await {
        Ok((_, run)) => run_response(&state, run, project).await,
        Err(error) => error.into_response(),
    }
}

#[derive(Debug, Deserialize)]
struct BatchLifecycleRequest {
    run_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct BatchDeleteRequest {
    run_ids: Vec<String>,
    #[serde(default)]
    force: bool,
}

fn validate_batch_ids(run_ids: &[String]) -> Result<Vec<(RunId, String)>, ApiError> {
    if run_ids.is_empty() {
        return Err(ApiError::bad_request("run_ids must contain at least one run ID."));
    }
    if run_ids.len() > MAX_BATCH_RUN_IDS {
        return Err(ApiError::bad_request(format!(
            "run_ids must contain no more than {MAX_BATCH_RUN_IDS} run IDs."
        )));
    }
    let mut seen = HashSet::with_capacity(run_ids.len());
    let mut ids = Vec::with_capacity(run_ids.len());
    for raw in run_ids {
        let id = RunId::from_str(raw)
            .map_err(|_| ApiError::bad_request(format!("run_ids contains invalid run ID: {raw}")))?;
        if !seen.insert(id) {
            return Err(ApiError::bad_request("run_ids must not contain duplicate IDs."));
        }
        ids.push((id, raw.clone()));
    }
    Ok(ids)
}

fn summary(requested: usize, succeeded: usize) -> Value {
    json!({
        "requested": requested,
        "succeeded": succeeded,
        "failed": requested - succeeded,
    })
}

async fn batch_archive(
    State(state): State<RunsState>,
    project: Project,
    Json(request): Json<BatchLifecycleRequest>,
) -> Response {
    batch_lifecycle(state, request.run_ids, ArchiveAction::Archive, &project).await
}

async fn batch_unarchive(
    State(state): State<RunsState>,
    project: Project,
    Json(request): Json<BatchLifecycleRequest>,
) -> Response {
    batch_lifecycle(state, request.run_ids, ArchiveAction::Unarchive, &project).await
}

async fn batch_lifecycle(state: RunsState, run_ids: Vec<String>, action: ArchiveAction, project: &Project) -> Response {
    if let Err(error) = state.authorizer.authorize(Capability::User) {
        return error.into_response();
    }
    if let Err(error) = resolve_project(&state, project) {
        return error.into_response();
    }
    let ids = match validate_batch_ids(&run_ids) {
        Ok(ids) => ids,
        Err(error) => return error.into_response(),
    };
    let mut results = Vec::with_capacity(ids.len());
    for (id, raw) in ids {
        results.push(batch_lifecycle_item(&state, &project, id, raw, action).await);
    }
    let succeeded = results.iter().filter(|result| result.get("ok") == Some(&json!(true))).count();
    let requested = results.len();
    let body = json!({"results": results, "summary": summary(requested, succeeded)});
    (StatusCode::OK, Json(body)).into_response()
}

async fn batch_lifecycle_item(state: &RunsState, project: &Project, id: RunId, raw: String, action: ArchiveAction) -> Value {
    match archive_one(state, project, id, action).await {
        Ok((outcome, run)) => {
            let name = match outcome {
                ArchiveOutcome::Archived => "archived",
                ArchiveOutcome::AlreadyArchived => "already_archived",
                ArchiveOutcome::Unarchived => "unarchived",
                ArchiveOutcome::NotArchived => "not_archived",
            };
            let body = body_of(&run, state, project).await.ok();
            let mut item = json!({"run_id": raw, "ok": true, "outcome": name});
            if let Some(body) = body {
                item["run"] = body;
            }
            item
        }
        Err(error) => {
            let outcome = match error.status() {
                StatusCode::NOT_FOUND => "not_found",
                StatusCode::CONFLICT => "conflict",
                _ => "error",
            };
            json!({
                "run_id": raw,
                "ok": false,
                "outcome": outcome,
                "error": error.into_response_entry(),
            })
        }
    }
}

async fn batch_delete(
    State(state): State<RunsState>,
    project: Project,
    Json(request): Json<BatchDeleteRequest>,
) -> Response {
    if let Err(error) = state.authorizer.authorize(Capability::User) {
        return error.into_response();
    }
    if let Err(error) = resolve_project(&state, &project) {
        return error.into_response();
    }
    let ids = match validate_batch_ids(&request.run_ids) {
        Ok(ids) => ids,
        Err(error) => return error.into_response(),
    };
    let mut results = Vec::with_capacity(ids.len());
    for (id, raw) in ids {
        results.push(batch_delete_item(&state, &project, id, raw, request.force).await);
    }
    let succeeded = results.iter().filter(|result| result.get("ok") == Some(&json!(true))).count();
    let requested = results.len();
    let body = json!({"results": results, "summary": summary(requested, succeeded)});
    (StatusCode::OK, Json(body)).into_response()
}

async fn batch_delete_item(state: &RunsState, project: &Project, id: RunId, raw: String, force: bool) -> Value {
    match delete_one(state, project, id, force).await {
        Ok(Deletion::Deleted) => json!({"run_id": raw, "ok": true, "outcome": "deleted"}),
        Ok(Deletion::AlreadyAbsent) => {
            json!({"run_id": raw, "ok": true, "outcome": "already_absent"})
        }
        Ok(Deletion::Releasing) => {
            let error = ApiError::conflict("run sandbox is still being released");
            json!({
                "run_id": raw,
                "ok": false,
                "outcome": "conflict",
                "error": error.into_response_entry(),
            })
        }
        Err(error) => {
            let outcome = if error.status() == StatusCode::CONFLICT { "conflict" } else { "error" };
            json!({
                "run_id": raw,
                "ok": false,
                "outcome": outcome,
                "error": error.into_response_entry(),
            })
        }
    }
}

async fn run_settings(State(state): State<RunsState>, project: Project, Path(raw): Path<String>) -> Response {
    if let Err(error) = state.authorizer.authorize(Capability::User) {
        return error.into_response();
    }
    if let Err(error) = resolve_project(&state, &project) {
        return error.into_response();
    }
    let id = match parse_path_id(&raw) {
        Ok(id) => id,
        Err(error) => return error.into_response(),
    };
    match state.store.settings(&project.0, id).await {
        Ok(Some(settings)) => (StatusCode::OK, Json(settings)).into_response(),
        Ok(None) => ApiError::not_found("Run settings not found.").into_response(),
        Err(StoreError::NotFound) => ApiError::not_found("Run not found.").into_response(),
        Err(error) => store_error(error).into_response(),
    }
}
