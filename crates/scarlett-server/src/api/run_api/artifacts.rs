use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::rejection::QueryRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use http_body_util::{BodyExt as _, Limited};
use serde::{Deserialize, Serialize};

pub mod archive;
pub mod commits;
pub mod connect;
mod diff;
pub mod files;
pub mod git;
mod patch;
pub mod ports;

use archive::{artifact_archive_body, latest_run_artifacts, read_artifact};
use ports::{
    Access, Artifact, ArtifactError, ArtifactSource, ArtifactStorePort, BaseCommitPort, Caller,
    FinalDiffPort, Principal, ProjectId, RunId, RunPort, RunProjection, StageId, WorkspacePort,
    authorize, validate_relative_path,
};

pub const ARTIFACT_MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
pub const BLOB_MAX_BODY_BYTES: usize = 4_718_592;

#[derive(Clone)]
pub struct ArtifactState {
    pub runs: Arc<dyn RunPort>,
    pub store: Arc<dyn ArtifactStorePort>,
    pub bases: Arc<dyn BaseCommitPort>,
    pub final_diffs: Arc<dyn FinalDiffPort>,
    pub workspaces: Arc<dyn WorkspacePort>,
    pub files_in_flight: files::FilesInFlight,
}

pub fn routes<S>(state: ArtifactState) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new()
        .route(
            "/runs/{id}/artifacts/content/{digest}",
            put(write_run_artifact_content).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/runs/{id}/blobs",
            post(write_run_blob).layer(DefaultBodyLimit::disable()),
        )
        .route("/runs/{id}/blobs/{blob_hash}", get(read_run_blob))
        .route("/runs/{id}/artifacts", get(list_run_artifacts))
        .route("/runs/{id}/artifacts/download", get(download_run_artifacts))
        .route(
            "/runs/{id}/stages/{stage_id}/artifacts",
            get(list_stage_artifacts),
        )
        .route(
            "/runs/{id}/stages/{stage_id}/artifacts/download",
            get(get_stage_artifact),
        )
        .route("/runs/{id}/files", get(files::list_run_files))
        .route("/runs/{id}/commits", get(commits::list_run_commits))
        .with_state(state)
}

fn authenticated(
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
    run_id: RunId,
    access: Access,
) -> Result<Caller, ArtifactError> {
    let principal = principal
        .ok_or_else(|| ArtifactError::new(StatusCode::UNAUTHORIZED, "Authentication required."))?
        .0;
    let scope = scope.ok_or_else(ArtifactError::run_not_found)?.0;
    if principal.org_id() != scope.org_id() || !principal.allows_project(scope.project_id()) {
        return Err(ArtifactError::run_not_found());
    }
    let kind = match principal.kind() {
        crate::units::contract::PrincipalKind::Worker { run_id, .. } => Principal::Worker {
            run_id: RunId::from_uuid(*run_id),
        },
        _ => Principal::User,
    };
    authorize(
        Some(Caller {
            org: Arc::from(scope.org_id()),
            project: ProjectId(scope.project_id()),
            principal: kind,
        }),
        run_id,
        access,
    )
}

async fn write_run_artifact_content(
    State(state): State<ArtifactState>,
    Path((id, digest)): Path<(String, String)>,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
    body: Body,
) -> Result<Response, ArtifactError> {
    write_capture(&state, id, digest, principal, scope, body).await
}

async fn write_capture(
    state: &ArtifactState,
    id: String,
    digest: String,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
    body: Body,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let caller = authenticated(principal, scope, run_id, Access::WorkerOnly)?;
    if !valid_hash(&digest) {
        return Err(ArtifactError::bad_request("Invalid blob hash."));
    }
    let expected = digest.to_ascii_lowercase();
    let bytes = read_capture_body(body).await?;
    let projection = state.runs.projection(caller.clone(), run_id).await?;
    if projection.archived {
        return Err(archived_error(run_id));
    }
    let matches = state
        .store
        .put_capture(&caller, run_id, &expected, &bytes)
        .await
        .map_err(|error| {
            if error.status == StatusCode::NOT_FOUND {
                return error;
            }
            tracing::error!(%run_id, status = error.status.as_u16(), "Artifact upload was not stored");
            ArtifactError::internal("Artifact storage failed.")
        })?;
    if !matches {
        return Err(ArtifactError::bad_request(
            "Artifact content does not match its digest.",
        ));
    }
    let confirmed = state
        .runs
        .confirm_after_capture(caller.clone(), run_id)
        .await
        .map_err(|error| {
            tracing::error!(%run_id, status = error.status.as_u16(), "Run lookup after artifact upload failed");
            ArtifactError::internal("Run projection failed.")
        })?;
    if confirmed.is_some() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    if let Err(error) = state.store.delete_capture(&caller, run_id, &expected).await {
        tracing::error!(%run_id, status = error.status.as_u16(), "Artifact cleanup after run deletion failed");
    }
    Err(ArtifactError::run_not_found())
}

async fn read_capture_body(body: Body) -> Result<Vec<u8>, ArtifactError> {
    read_body(body, ARTIFACT_MAX_FILE_BYTES).await
}

async fn read_body(body: Body, limit: usize) -> Result<Vec<u8>, ArtifactError> {
    match Limited::new(body, limit).collect().await {
        Ok(collected) => Ok(collected.to_bytes().to_vec()),
        Err(error) if error.is::<http_body_util::LengthLimitError>() => Err(ArtifactError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
        )),
        Err(_) => Err(ArtifactError::bad_request(
            "Request body could not be read.",
        )),
    }
}

fn archived_error(run_id: RunId) -> ArtifactError {
    ArtifactError::new(
        StatusCode::CONFLICT,
        format!(
            "run {run_id} is archived; run `run_api unarchive {run_id}` to restore it and try again"
        ),
    )
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

async fn write_run_blob(
    State(state): State<ArtifactState>,
    Path(id): Path<String>,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
    body: Body,
) -> Result<Response, ArtifactError> {
    write_blob(&state, id, principal, scope, body).await
}

async fn write_blob(
    state: &ArtifactState,
    id: String,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
    body: Body,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let caller = authenticated(principal, scope, run_id, Access::WorkerOrUser)?;
    let projection = state.runs.projection(caller.clone(), run_id).await?;
    if projection.archived {
        return Err(archived_error(run_id));
    }
    let body = read_body(body, BLOB_MAX_BODY_BYTES).await?;
    let hash = state.store.write_blob(&caller, run_id, &body).await?;
    Ok(Json(WriteBlobResponse { hash }).into_response())
}

#[derive(Serialize)]
struct WriteBlobResponse {
    hash: String,
}

async fn read_run_blob(
    State(state): State<ArtifactState>,
    Path((id, hash)): Path<(String, String)>,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    read_blob(&state, id, hash, principal, scope).await
}

async fn read_blob(
    state: &ArtifactState,
    id: String,
    hash: String,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    if !valid_hash(&hash) {
        return Err(ArtifactError::bad_request("Invalid blob hash."));
    }
    let hash = hash.to_ascii_lowercase();
    let caller = authenticated(principal, scope, run_id, Access::WorkerOrUser)?;
    state.runs.projection(caller.clone(), run_id).await?;
    match state.store.read_blob(&caller, run_id, &hash).await? {
        Some(bytes) => attachment(bytes, &hash),
        None => Err(ArtifactError::not_found("Blob not found.")),
    }
}

fn attachment(bytes: Vec<u8>, path: &str) -> Result<Response, ArtifactError> {
    let basename = path.rsplit('/').next().unwrap_or(path);
    let filename: String = basename
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect();
    let mut response = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/octet-stream")],
        bytes,
    )
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{filename}\""))
            .map_err(|_| ArtifactError::internal("Artifact download could not be prepared."))?,
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

async fn list_run_artifacts(
    State(state): State<ArtifactState>,
    Path(id): Path<String>,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    list_artifacts(&state, id, principal, scope).await
}

async fn list_artifacts(
    state: &ArtifactState,
    id: String,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let caller = authenticated(principal, scope, run_id, Access::UserOnly)?;
    let projection = state.runs.projection(caller.clone(), run_id).await?;
    let entries = merged_artifacts(state, &caller, run_id, &projection).await?;
    Ok(Json(RunArtifactListResponse {
        data: entries.iter().map(RunArtifactEntry::from).collect(),
    })
    .into_response())
}

#[derive(Serialize)]
struct RunArtifactListResponse {
    data: Vec<RunArtifactEntry>,
}

#[derive(Serialize)]
struct RunArtifactEntry {
    stage_id: String,
    node_slug: String,
    retry: u32,
    relative_path: String,
    size: u64,
}

impl From<&Artifact> for RunArtifactEntry {
    fn from(artifact: &Artifact) -> Self {
        Self {
            stage_id: artifact.stage_id.to_string(),
            node_slug: artifact.stage_id.node_id().to_string(),
            retry: artifact.retry,
            relative_path: artifact.relative_path.clone(),
            size: artifact.size,
        }
    }
}

async fn merged_artifacts(
    state: &ArtifactState,
    caller: &Caller,
    run_id: RunId,
    projection: &RunProjection,
) -> Result<Vec<Artifact>, ArtifactError> {
    let mut merged = BTreeMap::new();
    for capture in &projection.captures {
        merged
            .entry(artifact_key(
                capture.stage_id.clone(),
                capture.retry,
                &capture.relative_path,
            ))
            .or_insert_with(|| Artifact {
                stage_id: capture.stage_id.clone(),
                retry: capture.retry,
                relative_path: capture.relative_path.clone(),
                size: capture.size,
                source: ArtifactSource::Capture(capture.source, capture.hash.clone()),
            });
    }
    for stored in state.store.list_historical(caller, run_id).await? {
        merged
            .entry(artifact_key(
                stored.stage_id.clone(),
                stored.retry,
                &stored.relative_path,
            ))
            .or_insert_with(|| Artifact {
                stage_id: stored.stage_id,
                retry: stored.retry,
                relative_path: stored.relative_path,
                size: stored.size,
                source: ArtifactSource::Historical,
            });
    }
    Ok(merged.into_values().collect())
}

fn artifact_key(stage_id: StageId, retry: u32, path: &str) -> (StageId, u32, String) {
    (stage_id, retry, path.to_string())
}

async fn download_run_artifacts(
    State(state): State<ArtifactState>,
    Path(id): Path<String>,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    download_artifacts(&state, id, principal, scope).await
}

async fn download_artifacts(
    state: &ArtifactState,
    id: String,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let caller = authenticated(principal, scope, run_id, Access::UserOnly)?;
    let projection = state.runs.projection(caller.clone(), run_id).await?;
    let entries = merged_artifacts(state, &caller, run_id, &projection)
        .await
        .map_err(|error| {
            tracing::error!(%run_id, status = error.status.as_u16(), "Artifact archive listing failed");
            ArtifactError::internal("Artifact archive could not be prepared.")
        })?;
    let artifacts = latest_run_artifacts(run_id, entries, &projection);
    let body = artifact_archive_body(state.store.clone(), caller, run_id, artifacts);
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename=\"run-api-artifacts-{run_id}.zip\""
        ))
        .map_err(|_| ArtifactError::internal("Artifact archive could not be prepared."))?,
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

async fn list_stage_artifacts(
    State(state): State<ArtifactState>,
    Path((id, stage_id)): Path<(String, String)>,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    stage_artifacts(&state, id, stage_id, principal, scope).await
}

async fn stage_artifacts(
    state: &ArtifactState,
    id: String,
    stage_id: String,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let stage_id = StageId::parse(&stage_id)?;
    let caller = authenticated(principal, scope, run_id, Access::UserOnly)?;
    let projection = state.runs.projection(caller.clone(), run_id).await?;
    let entries = merged_artifacts(state, &caller, run_id, &projection).await?;
    Ok(Json(StageArtifactListResponse {
        data: entries
            .iter()
            .filter(|artifact| artifact.stage_id == stage_id)
            .map(|artifact| StageArtifactEntry {
                filename: artifact.relative_path.clone(),
                retry: artifact.retry,
                size: artifact.size,
            })
            .collect(),
    })
    .into_response())
}

#[derive(Serialize)]
struct StageArtifactListResponse {
    data: Vec<StageArtifactEntry>,
}

#[derive(Serialize)]
struct StageArtifactEntry {
    filename: String,
    retry: u32,
    size: u64,
}

#[derive(Deserialize)]
struct ArtifactFilenameParams {
    filename: Option<String>,
    retry: Option<u32>,
}

async fn get_stage_artifact(
    State(state): State<ArtifactState>,
    Path((id, stage_id)): Path<(String, String)>,
    params: Result<Query<ArtifactFilenameParams>, QueryRejection>,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    let Query(params) = params.map_err(invalid_query)?;
    stage_artifact(&state, id, stage_id, params, principal, scope).await
}

pub(super) fn invalid_query(rejection: QueryRejection) -> ArtifactError {
    ArtifactError::bad_request(rejection.body_text())
}

async fn stage_artifact(
    state: &ArtifactState,
    id: String,
    stage_id: String,
    params: ArtifactFilenameParams,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let stage_id = StageId::parse(&stage_id)?;
    let filename = params
        .filename
        .ok_or_else(|| ArtifactError::bad_request("Missing filename query parameter."))?;
    let retry = params
        .retry
        .ok_or_else(|| ArtifactError::bad_request("Missing retry query parameter."))?;
    let relative_path = validate_relative_path("filename", &filename)?;
    let caller = authenticated(principal, scope, run_id, Access::UserOnly)?;
    let projection = state.runs.projection(caller.clone(), run_id).await?;
    let capture = projection.captures.iter().find(|capture| {
        capture.stage_id == stage_id
            && capture.retry == retry
            && capture.relative_path == relative_path
    });
    let source = capture.map_or(ArtifactSource::Historical, |capture| {
        ArtifactSource::Capture(capture.source, capture.hash.clone())
    });
    let artifact = Artifact {
        stage_id,
        retry,
        relative_path,
        size: capture.map_or(0, |capture| capture.size),
        source,
    };
    let bytes = read_artifact(&state.store, &caller, run_id, &artifact).await?;
    bytes
        .map(|bytes| attachment(bytes, &artifact.relative_path))
        .transpose()?
        .ok_or_else(|| ArtifactError::not_found("Artifact not found."))
}

#[cfg(test)]
#[path = "artifacts-tests.rs"]
mod tests;
