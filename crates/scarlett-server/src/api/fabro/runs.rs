#[path = "runs/access.rs"]
pub mod access;
#[path = "runs/batch.rs"]
mod batch;
#[path = "runs/codec.rs"]
pub(crate) mod codec;
#[path = "runs/error.rs"]
mod error;
#[path = "runs/port.rs"]
pub mod port;
#[path = "runs/production.rs"]
mod production;
#[cfg(test)]
#[path = "runs/production-router-tests.rs"]
mod production_router_tests;
#[path = "runs/query.rs"]
mod query;
#[path = "runs/request.rs"]
mod request;
#[path = "runs/shape.rs"]
pub(crate) mod shape;
#[path = "runs/store.rs"]
pub(crate) mod store;

pub fn production_state(pool: sqlx::PgPool) -> RunsState {
    RunsState {
        access: Arc::new(production::ProductionAccess),
        store: Arc::new(store::PgRunStore::new(pool)),
    }
}

use std::str::FromStr;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;

use access::{Access, Capability, Scope};
pub use codec::RunId;
pub use error::ApiError;
use error::Failure;
use port::{ArchiveOutcome, Resolution, RunStore, RunView, Settings, StoreError};
use request::Call;
pub use shape::{FailureReason, RunRecord, RunStatus};

const MAX_TITLE_CHARS: usize = 100;
const MAX_BODY_BYTES: usize = 4_718_592;
const SHORT_ID_CHARS: usize = 12;

#[derive(Clone)]
pub struct RunsState {
    pub store: Arc<dyn RunStore>,
    pub access: Arc<dyn Access>,
}

pub fn router(state: RunsState) -> Router {
    Router::new()
        .nest(
            "/api/v1",
            Router::new()
                .route("/runs", get(list_runs))
                .route("/runs/resolve", get(resolve_run))
                .route("/runs/archive", post(batch::archive))
                .route("/runs/unarchive", post(batch::unarchive))
                .route("/runs/delete", post(batch::delete))
                .route(
                    "/runs/{id}",
                    get(retrieve_run).patch(update_run).delete(delete_run),
                )
                .route("/runs/{id}/parent", put(link_parent).delete(unlink_parent))
                .route("/runs/{id}/archive", post(archive_run))
                .route("/runs/{id}/unarchive", post(unarchive_run))
                .route("/runs/{id}/settings", get(run_settings))
                .layer(DefaultBodyLimit::max(MAX_BODY_BYTES)),
        )
        .with_state(state)
}

fn store_error(error: StoreError) -> ApiError {
    match error {
        StoreError::NotFound => ApiError::not_found("Run not found."),
        StoreError::ParentNotFound => ApiError::not_found("Parent run not found."),
        StoreError::Cycle => ApiError::bad_request("Parent link would create a cycle."),
        StoreError::SelfParent => ApiError::bad_request("A run cannot be its own parent."),
        StoreError::Active(_) => ApiError::conflict("run is not in a terminal state"),
        StoreError::HasChildren => ApiError::conflict("run has engine children"),
        StoreError::Releasing => ApiError::conflict("run sandbox is still being released"),
        StoreError::CleanupPending => ApiError::conflict(
            "Run deleted, but remote sandbox cleanup is pending; retry deletion to check cleanup.",
        ),
        StoreError::Budget => {
            ApiError::conflict("run budget could not be settled; retry the request")
                .with_code("run_budget_unsettled")
        }
        StoreError::Contended => {
            ApiError::conflict("run is being changed by another request; retry the request")
                .with_code("run_contended")
        }
        StoreError::Database => ApiError::internal("run store failed"),
    }
}

fn run_response(view: &RunView) -> Response {
    (StatusCode::OK, Json(shape::run_json(view))).into_response()
}

async fn list_runs(State(state): State<RunsState>, mut call: Call) -> Result<Response, Failure> {
    let scope = call.admit(Capability::RunTools).await?;
    let query = query::parse_list_query(call.raw_query())?;
    let page = state
        .store
        .list(&scope, &query)
        .await
        .map_err(store_error)?;
    let returned = u64::try_from(page.runs.len()).unwrap_or(u64::MAX);
    let consumed = u64::from(query.offset).saturating_add(returned);
    let body = shape::PageBody {
        data: page.runs.iter().map(shape::run_json).collect(),
        meta: shape::PageMeta {
            has_more: returned > 0 && consumed < page.total,
            total: page.total,
        },
    };
    Ok((StatusCode::OK, Json(body)).into_response())
}

#[derive(Deserialize)]
struct ResolveParams {
    selector: String,
}

async fn resolve_run(State(state): State<RunsState>, mut call: Call) -> Result<Response, Failure> {
    let scope = call.admit(Capability::RunTools).await?;
    let params: ResolveParams = call.query()?;
    let selector = params.selector.trim();
    if selector.is_empty() {
        return Err(ApiError::bad_request("Run selector must not be empty.").into());
    }
    let resolution = state
        .store
        .resolve(&scope, selector)
        .await
        .map_err(store_error)?;
    match resolution {
        Resolution::Found(view) => Ok(run_response(&view)),
        Resolution::Ambiguous { total, first } => {
            Err(query::ambiguous_prefix(selector, total, &first).into())
        }
        Resolution::Missing => Err(ApiError::not_found(format!(
            "No run found matching '{selector}' (tried run ID prefix and workflow name)"
        ))
        .into()),
    }
}

async fn retrieve_run(State(state): State<RunsState>, mut call: Call) -> Result<Response, Failure> {
    let (scope, id) = call.admit_run().await?;
    let view = state.store.get(&scope, id).await.map_err(store_error)?;
    Ok(run_response(&view))
}

#[derive(Deserialize)]
struct UpdateRunRequest {
    title: String,
}

fn normalize_title(title: &str) -> Result<&str, ApiError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(ApiError::bad_request("run title must not be blank"));
    }
    if title.chars().any(char::is_control) {
        return Err(ApiError::bad_request("run title must be a single line"));
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        return Err(ApiError::bad_request(
            "run title must be at most 100 characters",
        ));
    }
    Ok(title)
}

async fn update_run(State(state): State<RunsState>, mut call: Call) -> Result<Response, Failure> {
    let scope = call.admit(Capability::User).await?;
    let id = call.run_id().await?;
    let request: UpdateRunRequest = serde_json::from_slice(&call.bytes().await?)
        .map_err(|error| ApiError::bad_request(error.to_string()))?;
    let title = normalize_title(&request.title)?;
    let view = state
        .store
        .set_title(&scope, id, title)
        .await
        .map_err(store_error)?;
    Ok(run_response(&view))
}

#[derive(Deserialize)]
struct DeleteParams {
    #[serde(default)]
    force: bool,
}

fn delete_error(id: RunId, error: StoreError) -> ApiError {
    let id = id.to_string();
    match error {
        StoreError::Active(status) => ApiError::conflict(format!(
            "cannot remove active run {} (status: {}, use force=true or --force to force)",
            &id[..SHORT_ID_CHARS],
            status.display_text()
        )),
        StoreError::HasChildren => ApiError::conflict(format!(
            "cannot remove run {id} while it has engine children"
        )),
        other => store_error(other),
    }
}

async fn delete_run(State(state): State<RunsState>, mut call: Call) -> Result<Response, Failure> {
    let scope = call.admit(Capability::User).await?;
    let id = call.run_id().await?;
    let params: DeleteParams = call.query()?;
    state
        .store
        .delete(&scope, id, params.force)
        .await
        .map_err(|error| delete_error(id, error))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct UpdateParentRequest {
    parent_id: String,
}

async fn link_parent(State(state): State<RunsState>, mut call: Call) -> Result<Response, Failure> {
    let (scope, id) = call.admit_run().await?;
    let request: UpdateParentRequest = call.json().await?;
    let parent = RunId::from_str(&request.parent_id)
        .map_err(|error| ApiError::bad_request(format!("invalid parent run ID: {error}")))?;
    let view = state
        .store
        .link_parent(&scope, id, parent)
        .await
        .map_err(store_error)?;
    Ok(run_response(&view))
}

async fn unlink_parent(
    State(state): State<RunsState>,
    mut call: Call,
) -> Result<Response, Failure> {
    let (scope, id) = call.admit_run().await?;
    let view = state
        .store
        .unlink_parent(&scope, id)
        .await
        .map_err(store_error)?;
    Ok(run_response(&view))
}

#[derive(Clone, Copy)]
enum ArchiveAction {
    Archive,
    Unarchive,
}

fn archive_error(id: RunId, action: ArchiveAction, error: StoreError) -> ApiError {
    let StoreError::Active(status) = error else {
        return store_error(error);
    };
    let status = status.display_text();
    ApiError::conflict(match action {
        ArchiveAction::Archive => format!(
            "run {id} must be terminal (succeeded, failed, or dead) to archive; current status is {status}"
        ),
        ArchiveAction::Unarchive => {
            format!("run {id} is not archived (status: {status}); nothing to unarchive")
        }
    })
}

async fn change_archive(
    state: &RunsState,
    scope: &Scope,
    id: RunId,
    action: ArchiveAction,
) -> Result<(ArchiveOutcome, RunView), ApiError> {
    match action {
        ArchiveAction::Archive => state.store.archive(scope, id).await,
        ArchiveAction::Unarchive => state.store.unarchive(scope, id).await,
    }
    .map_err(|error| archive_error(id, action, error))
}

async fn archive_run(State(state): State<RunsState>, mut call: Call) -> Result<Response, Failure> {
    let (scope, id) = call.admit_run().await?;
    let (_, view) = change_archive(&state, &scope, id, ArchiveAction::Archive).await?;
    Ok(run_response(&view))
}

async fn unarchive_run(
    State(state): State<RunsState>,
    mut call: Call,
) -> Result<Response, Failure> {
    let (scope, id) = call.admit_run().await?;
    let (_, view) = change_archive(&state, &scope, id, ArchiveAction::Unarchive).await?;
    Ok(run_response(&view))
}

async fn run_settings(State(state): State<RunsState>, mut call: Call) -> Result<Response, Failure> {
    let scope = call.admit(Capability::User).await?;
    let id = call.run_id().await?;
    match state
        .store
        .settings(&scope, id)
        .await
        .map_err(store_error)?
    {
        Settings::Stored(settings) => Ok((StatusCode::OK, Json(settings)).into_response()),
        Settings::NotStored => Err(ApiError::not_found("Run settings not found.").into()),
    }
}
