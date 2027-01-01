use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use async_zip::base::write::ZipFileWriter;
use async_zip::{Compression, ZipEntryBuilder};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::SinkExt as _;
use futures_util::io::AsyncWriteExt as _;
use http_body_util::{BodyExt as _, Limited};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;
use tokio::io::BufWriter;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::io::{CopyToBytes, SinkWriter};
use tokio_util::sync::PollSender;
use ulid::Ulid;

pub const ARTIFACT_MAX_FILE_BYTES: usize = 10 * 1024 * 1024;
pub const BLOB_MAX_BODY_BYTES: usize = 4_718_592;
const ARCHIVE_STREAM_CHANNEL_CAPACITY: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArtifactOperation {
    pub name: &'static str,
    pub method: &'static str,
    pub path: &'static str,
    pub body_limit: usize,
}

pub const ARTIFACT_OPERATIONS: &[ArtifactOperation] = &[
    ArtifactOperation {
        name: "writeRunArtifactContent",
        method: "PUT",
        path: "/api/v1/runs/{id}/artifacts/content/{digest}",
        body_limit: ARTIFACT_MAX_FILE_BYTES,
    },
    ArtifactOperation {
        name: "writeRunBlob",
        method: "POST",
        path: "/api/v1/runs/{id}/blobs",
        body_limit: BLOB_MAX_BODY_BYTES,
    },
    ArtifactOperation {
        name: "readRunBlob",
        method: "GET",
        path: "/api/v1/runs/{id}/blobs/{blobHash}",
        body_limit: BLOB_MAX_BODY_BYTES,
    },
    ArtifactOperation {
        name: "listRunArtifacts",
        method: "GET",
        path: "/api/v1/runs/{id}/artifacts",
        body_limit: BLOB_MAX_BODY_BYTES,
    },
    ArtifactOperation {
        name: "downloadRunArtifacts",
        method: "GET",
        path: "/api/v1/runs/{id}/artifacts/download",
        body_limit: BLOB_MAX_BODY_BYTES,
    },
    ArtifactOperation {
        name: "listStageArtifacts",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/artifacts",
        body_limit: BLOB_MAX_BODY_BYTES,
    },
    ArtifactOperation {
        name: "getStageArtifact",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/artifacts/download",
        body_limit: BLOB_MAX_BODY_BYTES,
    },
];
const ARCHIVE_WRITE_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RunId(Ulid);

impl RunId {
    pub fn parse(value: &str) -> Result<Self, ArtifactError> {
        value
            .parse()
            .map(Self)
            .map_err(|_| ArtifactError::bad_request("Invalid run ID."))
    }

    pub fn as_string(&self) -> String {
        self.0.to_string()
    }
}

impl std::fmt::Display for RunId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StageId {
    node_id: String,
    visit: u32,
}

impl StageId {
    pub fn parse(value: &str) -> Result<Self, ArtifactError> {
        let (node_id, visit) = value
            .rsplit_once('@')
            .filter(|(node, visit)| !node.is_empty() && !visit.is_empty())
            .ok_or_else(|| ArtifactError::bad_request("Invalid stage ID."))?;
        let visit = visit
            .parse::<u32>()
            .ok()
            .filter(|visit| *visit > 0)
            .ok_or_else(|| ArtifactError::bad_request("Invalid stage ID."))?;
        Ok(Self {
            node_id: node_id.to_string(),
            visit,
        })
    }

    pub fn node_id(&self) -> &str {
        &self.node_id
    }
}

impl std::fmt::Display for StageId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}@{}", self.node_id, self.visit)
    }
}

impl Ord for StageId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.node_id
            .cmp(&other.node_id)
            .then_with(|| self.visit.cmp(&other.visit))
    }
}

impl PartialOrd for StageId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Principal {
    Worker { run_id: RunId },
    User,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    WorkerOnly,
    WorkerOrUser,
    UserOnly,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunProjection {
    pub stages: Vec<StageId>,
    pub boundary_nodes: Vec<String>,
    pub captures: Vec<Capture>,
    pub archived: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Capture {
    pub stage_id: StageId,
    pub retry: u32,
    pub relative_path: String,
    pub hash: String,
    pub size: u64,
    pub source: CaptureSource,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureSource {
    Blob,
    Object,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StoredArtifact {
    pub stage_id: StageId,
    pub retry: u32,
    pub relative_path: String,
    pub size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Artifact {
    pub stage_id: StageId,
    pub retry: u32,
    pub relative_path: String,
    pub size: u64,
    pub source: ArtifactSource,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ArtifactSource {
    Capture(CaptureSource, String),
    Historical,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{detail}")]
pub struct ArtifactError {
    pub status: StatusCode,
    pub detail: String,
}

impl ArtifactError {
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

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, detail)
    }
}

pub trait ErrorEncoder: Send + Sync + 'static {
    fn encode(&self, error: &ArtifactError) -> Response;
}

#[derive(Clone)]
pub struct FabroErrorEncoder;

#[derive(Serialize)]
struct ErrorEnvelope {
    errors: Vec<ErrorEntry>,
}

#[derive(Serialize)]
struct ErrorEntry {
    status: String,
    title: String,
    detail: String,
}

impl ErrorEncoder for FabroErrorEncoder {
    fn encode(&self, error: &ArtifactError) -> Response {
        let body = ErrorEnvelope {
            errors: vec![ErrorEntry {
                status: error.status.as_u16().to_string(),
                title: error
                    .status
                    .canonical_reason()
                    .unwrap_or("Unknown")
                    .to_string(),
                detail: error.detail.clone(),
            }],
        };
        (error.status, Json(body)).into_response()
    }
}

#[async_trait]
pub trait RunPort: Send + Sync + 'static {
    async fn projection(
        &self,
        run_id: RunId,
        principal: Option<&Principal>,
    ) -> Result<RunProjection, ArtifactError>;
    async fn confirm_after_capture(
        &self,
        run_id: RunId,
        principal: Option<&Principal>,
    ) -> Result<bool, ArtifactError>;
}

#[async_trait]
pub trait PrincipalPort: Send + Sync + 'static {
    fn principal(&self, headers: &HeaderMap) -> Result<Option<Principal>, ArtifactError>;

    fn authorize(
        &self,
        principal: Option<&Principal>,
        run_id: RunId,
        access: Access,
    ) -> Result<(), ArtifactError> {
        match (principal, access) {
            (None, _) => Err(ArtifactError::new(
                StatusCode::UNAUTHORIZED,
                "Authentication required.",
            )),
            (Some(Principal::User), Access::WorkerOnly) => Err(forbidden()),
            (Some(Principal::Worker { .. }), Access::UserOnly) => Err(forbidden()),
            (Some(Principal::Worker { run_id: worker }), _)
                if *worker != run_id && access != Access::UserOnly =>
            {
                Err(forbidden())
            }
            _ => Ok(()),
        }
    }
}

fn forbidden() -> ArtifactError {
    ArtifactError::new(StatusCode::FORBIDDEN, "Access denied.")
}

#[async_trait]
pub trait ArtifactStorePort: Send + Sync + 'static {
    async fn write_blob(&self, bytes: &[u8]) -> Result<String, ArtifactError>;
    async fn read_blob(&self, hash: &str) -> Result<Option<Vec<u8>>, ArtifactError>;
    async fn put_capture(
        &self,
        run_id: RunId,
        expected: &str,
        bytes: &[u8],
    ) -> Result<bool, ArtifactError>;
    async fn read_capture(
        &self,
        run_id: RunId,
        hash: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError>;
    async fn delete_capture(&self, run_id: RunId, hash: &str) -> Result<(), ArtifactError>;
    async fn list_historical(&self, run_id: RunId) -> Result<Vec<StoredArtifact>, ArtifactError>;
    async fn read_historical(
        &self,
        run_id: RunId,
        stage_id: &StageId,
        retry: u32,
        path: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError>;
}

#[derive(Clone)]
pub struct ArtifactState {
    pub runs: Arc<dyn RunPort>,
    pub principals: Arc<dyn PrincipalPort>,
    pub store: Arc<dyn ArtifactStorePort>,
    pub errors: Arc<dyn ErrorEncoder>,
}

pub fn routes(state: ArtifactState) -> Router {
    Router::new()
        .route(
            "/runs/{id}/artifacts/content/{digest}",
            put(write_run_artifact_content).layer(DefaultBodyLimit::max(ARTIFACT_MAX_FILE_BYTES)),
        )
        .route("/runs/{id}/blobs", post(write_run_blob))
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
        .with_state(state)
}

fn respond(state: &ArtifactState, result: Result<Response, ArtifactError>) -> Response {
    result.unwrap_or_else(|error| state.errors.encode(&error))
}

fn authenticated(
    state: &ArtifactState,
    headers: &HeaderMap,
    run_id: RunId,
    access: Access,
) -> Result<Option<Principal>, ArtifactError> {
    let principal = state.principals.principal(headers)?;
    state
        .principals
        .authorize(principal.as_ref(), run_id, access)?;
    Ok(principal)
}

async fn load_projection(
    state: &ArtifactState,
    run_id: RunId,
    principal: Option<&Principal>,
) -> Result<RunProjection, ArtifactError> {
    state.runs.projection(run_id, principal).await
}

async fn write_run_artifact_content(
    State(state): State<ArtifactState>,
    Path((id, digest)): Path<(String, String)>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    respond(
        &state,
        write_capture(&state, id, digest, &headers, body).await,
    )
}

async fn write_capture(
    state: &ArtifactState,
    id: String,
    digest: String,
    headers: &HeaderMap,
    body: Body,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let principal = authenticated(state, headers, run_id, Access::WorkerOnly)?;
    if !valid_hash(&digest) {
        return Err(ArtifactError::bad_request("Invalid blob hash."));
    }
    let expected = digest.to_ascii_lowercase();
    let bytes = read_capture_body(body).await?;
    let projection = load_projection(state, run_id, principal.as_ref()).await?;
    if projection.archived {
        return Err(archived_error(run_id));
    }
    let matches = state
        .store
        .put_capture(run_id, &expected, &bytes)
        .await
        .map_err(|_| ArtifactError::internal("Artifact storage failed."))?;
    if !matches {
        return Err(ArtifactError::bad_request(
            "Artifact content does not match its digest.",
        ));
    }
    if !state
        .runs
        .confirm_after_capture(run_id, principal.as_ref())
        .await?
    {
        state.store.delete_capture(run_id, &expected).await?;
        return Err(ArtifactError::not_found("Run not found."));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn read_capture_body(body: Body) -> Result<Vec<u8>, ArtifactError> {
    let limited = Limited::new(body, ARTIFACT_MAX_FILE_BYTES);
    match limited.collect().await {
        Ok(collected) => Ok(collected.to_bytes().to_vec()),
        Err(error) if error.is::<http_body_util::LengthLimitError>() => Err(ArtifactError::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Artifact request body could not be read within the 10 MiB limit.",
        )),
        Err(_) => Err(ArtifactError::bad_request(
            "Artifact request body could not be read within the 10 MiB limit.",
        )),
    }
}

fn archived_error(run_id: RunId) -> ArtifactError {
    ArtifactError::new(
        StatusCode::CONFLICT,
        format!(
            "run {run_id} is archived; run `fabro unarchive {run_id}` to restore it and try again"
        ),
    )
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

async fn write_run_blob(
    State(state): State<ArtifactState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    respond(&state, write_blob(&state, id, &headers, body).await)
}

async fn write_blob(
    state: &ArtifactState,
    id: String,
    headers: &HeaderMap,
    body: Body,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let principal = authenticated(state, headers, run_id, Access::WorkerOrUser)?;
    let projection = load_projection(state, run_id, principal.as_ref()).await?;
    if projection.archived {
        return Err(archived_error(run_id));
    }
    let body = Limited::new(body, BLOB_MAX_BODY_BYTES)
        .collect()
        .await
        .map_err(|error| {
            if error.is::<http_body_util::LengthLimitError>() {
                ArtifactError::new(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large")
            } else {
                ArtifactError::bad_request("Request body could not be read.")
            }
        })?;
    let hash = state.store.write_blob(&body.to_bytes()).await?;
    Ok(Json(WriteBlobResponse { hash }).into_response())
}

#[derive(Serialize)]
struct WriteBlobResponse {
    hash: String,
}

async fn read_run_blob(
    State(state): State<ArtifactState>,
    Path((id, hash)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    respond(&state, read_blob(&state, id, hash, &headers).await)
}

async fn read_blob(
    state: &ArtifactState,
    id: String,
    hash: String,
    headers: &HeaderMap,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    if !valid_hash(&hash) {
        return Err(ArtifactError::bad_request("Invalid blob hash."));
    }
    let principal = authenticated(state, headers, run_id, Access::WorkerOrUser)?;
    load_projection(state, run_id, principal.as_ref()).await?;
    match state.store.read_blob(&hash.to_ascii_lowercase()).await? {
        Some(bytes) => Ok(octet_stream(bytes)),
        None => Err(ArtifactError::not_found("Blob not found.")),
    }
}

fn octet_stream(bytes: Vec<u8>) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/octet-stream")],
        bytes,
    )
        .into_response()
}

async fn list_run_artifacts(
    State(state): State<ArtifactState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    respond(&state, list_artifacts(&state, id, &headers).await)
}

async fn list_artifacts(
    state: &ArtifactState,
    id: String,
    headers: &HeaderMap,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let principal = authenticated(state, headers, run_id, Access::UserOnly)?;
    let projection = load_projection(state, run_id, principal.as_ref()).await?;
    let entries = merged_artifacts(state, run_id, &projection).await?;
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
    for stored in state.store.list_historical(run_id).await? {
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
    headers: HeaderMap,
) -> Response {
    respond(&state, download_artifacts(&state, id, &headers).await)
}

async fn download_artifacts(
    state: &ArtifactState,
    id: String,
    headers: &HeaderMap,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let principal = authenticated(state, headers, run_id, Access::UserOnly)?;
    let projection = load_projection(state, run_id, principal.as_ref()).await?;
    let entries = merged_artifacts(state, run_id, &projection)
        .await
        .map_err(|_| ArtifactError::internal("Artifact archive could not be prepared."))?;
    let artifacts = latest_run_artifacts(entries, &projection);
    let body = artifact_archive_body(state.store.clone(), run_id, artifacts);
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename=\"fabro-artifacts-{run_id}.zip\""
        ))
        .map_err(|_| ArtifactError::internal("Artifact archive could not be prepared."))?,
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    Ok(response)
}

fn latest_run_artifacts(entries: Vec<Artifact>, projection: &RunProjection) -> Vec<Artifact> {
    let stage_order: HashMap<String, usize> = projection
        .stages
        .iter()
        .enumerate()
        .map(|(order, stage)| (stage.to_string(), order))
        .collect();
    let mut latest: HashMap<String, Artifact> = HashMap::new();
    for artifact in entries {
        if projection
            .boundary_nodes
            .iter()
            .any(|node| node == artifact.stage_id.node_id())
            || validate_relative_path("filename", &artifact.relative_path).is_err()
        {
            continue;
        }
        let rank = (
            stage_order.get(&artifact.stage_id.to_string()).copied(),
            artifact.retry,
            artifact.stage_id.to_string(),
        );
        let replace = latest.get(&artifact.relative_path).is_none_or(|existing| {
            let existing_rank = (
                stage_order.get(&existing.stage_id.to_string()).copied(),
                existing.retry,
                existing.stage_id.to_string(),
            );
            rank > existing_rank
        });
        if replace {
            latest.insert(artifact.relative_path.clone(), artifact);
        }
    }
    let mut artifacts: Vec<_> = latest.into_values().collect();
    artifacts.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    artifacts
}

#[derive(Debug, thiserror::Error)]
enum ArchiveError {
    #[error("archive output failed: {0}")]
    Io(#[from] io::Error),
    #[error("artifact read failed: {0}")]
    Store(#[from] ArtifactError),
    #[error("ZIP write failed: {0}")]
    Zip(#[from] async_zip::error::ZipError),
}

async fn read_artifact(
    store: &Arc<dyn ArtifactStorePort>,
    run_id: RunId,
    artifact: &Artifact,
) -> Result<Option<Vec<u8>>, ArtifactError> {
    match &artifact.source {
        ArtifactSource::Capture(CaptureSource::Blob, hash) => store.read_blob(hash).await,
        ArtifactSource::Capture(CaptureSource::Object, hash) => {
            store.read_capture(run_id, hash).await
        }
        ArtifactSource::Historical => {
            store
                .read_historical(
                    run_id,
                    &artifact.stage_id,
                    artifact.retry,
                    &artifact.relative_path,
                )
                .await
        }
    }
}

async fn write_artifact_archive<W>(
    writer: W,
    store: Arc<dyn ArtifactStorePort>,
    run_id: RunId,
    artifacts: Vec<Artifact>,
) -> Result<(), ArchiveError>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut archive = ZipFileWriter::with_tokio(writer);
    for artifact in artifacts {
        let Some(bytes) = read_artifact(&store, run_id, &artifact).await? else {
            continue;
        };
        let entry = ZipEntryBuilder::new(artifact.relative_path.into(), Compression::Deflate);
        let mut destination = archive.write_entry_stream(entry).await?;
        destination.write_all(&bytes).await?;
        destination.close().await?;
    }
    let mut writer = archive.close().await?.into_inner();
    writer.shutdown().await?;
    Ok(())
}

fn artifact_archive_body(
    store: Arc<dyn ArtifactStorePort>,
    run_id: RunId,
    artifacts: Vec<Artifact>,
) -> Body {
    let (sender, receiver) =
        mpsc::channel::<Result<Bytes, io::Error>>(ARCHIVE_STREAM_CHANNEL_CAPACITY);
    let error_sender = sender.clone();
    let sink = PollSender::new(sender)
        .sink_map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
        .with(|chunk: Bytes| {
            std::future::ready(Ok::<Result<Bytes, io::Error>, io::Error>(Ok(chunk)))
        });
    let writer = BufWriter::with_capacity(
        ARCHIVE_WRITE_BUFFER_BYTES,
        SinkWriter::new(CopyToBytes::new(sink)),
    );
    tokio::spawn(async move {
        if write_artifact_archive(writer, store, run_id, artifacts)
            .await
            .is_err()
        {
            let _ = error_sender
                .send(Err(io::Error::other("artifact archive stream failed")))
                .await;
        }
    });
    Body::from_stream(ReceiverStream::new(receiver))
}

async fn list_stage_artifacts(
    State(state): State<ArtifactState>,
    Path((id, stage_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    respond(
        &state,
        stage_artifacts(&state, id, stage_id, &headers).await,
    )
}

async fn stage_artifacts(
    state: &ArtifactState,
    id: String,
    stage_id: String,
    headers: &HeaderMap,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let stage_id = StageId::parse(&stage_id)?;
    let principal = authenticated(state, headers, run_id, Access::UserOnly)?;
    let projection = load_projection(state, run_id, principal.as_ref()).await?;
    let entries = merged_artifacts(state, run_id, &projection).await?;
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
    Query(params): Query<ArtifactFilenameParams>,
    headers: HeaderMap,
) -> Response {
    respond(
        &state,
        stage_artifact(&state, id, stage_id, params, &headers).await,
    )
}

async fn stage_artifact(
    state: &ArtifactState,
    id: String,
    stage_id: String,
    params: ArtifactFilenameParams,
    headers: &HeaderMap,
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
    let principal = authenticated(state, headers, run_id, Access::UserOnly)?;
    let projection = load_projection(state, run_id, principal.as_ref()).await?;
    let capture = projection.captures.iter().find(|capture| {
        capture.stage_id == stage_id
            && capture.retry == retry
            && capture.relative_path == relative_path
    });
    let bytes = match capture {
        Some(capture) => match capture.source {
            CaptureSource::Blob => state.store.read_blob(&capture.hash).await?,
            CaptureSource::Object => state.store.read_capture(run_id, &capture.hash).await?,
        },
        None => {
            state
                .store
                .read_historical(run_id, &stage_id, retry, &relative_path)
                .await?
        }
    };
    bytes
        .map(octet_stream)
        .ok_or_else(|| ArtifactError::not_found("Artifact not found."))
}

pub fn validate_relative_path(kind: &str, value: &str) -> Result<String, ArtifactError> {
    if value.is_empty() {
        return Err(ArtifactError::bad_request(format!(
            "{kind} must not be empty"
        )));
    }
    if value.contains('\\') {
        return Err(ArtifactError::bad_request(format!(
            "{kind} must not contain backslashes"
        )));
    }
    let segments: Vec<_> = value.split('/').collect();
    if segments.iter().any(|segment| segment.is_empty()) {
        return Err(ArtifactError::bad_request(format!(
            "{kind} must not contain empty path segments"
        )));
    }
    if segments
        .iter()
        .any(|segment| matches!(*segment, "." | ".."))
    {
        return Err(ArtifactError::bad_request(format!(
            "{kind} must be a relative path without '.' or '..' segments"
        )));
    }
    Ok(segments.join("/"))
}

#[cfg(test)]
#[path = "artifacts-tests.rs"]
mod tests;
