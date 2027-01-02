use std::sync::Arc;

use async_trait::async_trait;
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use serde::Serialize;
use ulid::Ulid;
use uuid::Uuid;

use super::git::GitWorkspace;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RunId(Ulid);

impl RunId {
    pub fn parse(value: &str) -> Result<Self, ArtifactError> {
        value
            .parse()
            .map(Self)
            .map_err(|_| ArtifactError::bad_request("Invalid run ID."))
    }

    pub fn uuid(self) -> Uuid {
        Uuid::from_u128(self.0.0)
    }

    pub fn from_uuid(value: Uuid) -> Self {
        Self(Ulid(value.as_u128()))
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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ProjectId(pub Uuid);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Principal {
    Worker { run_id: RunId },
    User,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Caller {
    pub org: Arc<str>,
    pub project: ProjectId,
    pub principal: Principal,
}

impl Caller {
    pub fn project_key(&self) -> String {
        self.project.0.to_string()
    }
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
    pub code: Option<&'static str>,
}

impl ArtifactError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: None,
        }
    }

    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, detail)
    }

    pub fn run_not_found() -> Self {
        Self::not_found("Run not found.")
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, detail)
    }

    pub fn workspace_unavailable(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, detail)
    }

    pub fn not_available(detail: impl Into<String>) -> Self {
        Self {
            code: Some("not_available"),
            ..Self::new(StatusCode::CONFLICT, detail)
        }
    }
}

#[derive(Serialize)]
struct ErrorEnvelope<'a> {
    errors: [ErrorEntry<'a>; 1],
}

#[derive(Serialize)]
struct ErrorEntry<'a> {
    status: String,
    title: &'a str,
    detail: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'a str>,
}

impl IntoResponse for ArtifactError {
    fn into_response(self) -> Response {
        let body = ErrorEnvelope {
            errors: [ErrorEntry {
                status: self.status.as_u16().to_string(),
                title: self.status.canonical_reason().unwrap_or("Unknown"),
                detail: &self.detail,
                code: self.code,
            }],
        };
        (self.status, Json(body)).into_response()
    }
}

#[async_trait]
pub trait RunPort: Send + Sync + 'static {
    async fn projection(
        &self,
        caller: Caller,
        run_id: RunId,
    ) -> Result<RunProjection, ArtifactError>;
    async fn confirm_after_capture(
        &self,
        caller: Caller,
        run_id: RunId,
    ) -> Result<Option<RunProjection>, ArtifactError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BaseCommit {
    Captured(String),
    Unavailable,
}

#[async_trait]
pub trait BaseCommitPort: Send + Sync + 'static {
    async fn base_commit(
        &self,
        caller: &Caller,
        run_id: RunId,
    ) -> Result<Option<BaseCommit>, ArtifactError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StoredPatch {
    Inline(String),
    Blob(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FinalDiff {
    pub patch: StoredPatch,
    pub final_sha: Option<String>,
    pub concluded_at: Timestamp,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinalDiffResult {
    Captured(FinalDiff),
    Unavailable,
}

#[async_trait]
pub trait FinalDiffPort: Send + Sync + 'static {
    async fn final_diff(
        &self,
        caller: &Caller,
        run_id: RunId,
    ) -> Result<Option<FinalDiffResult>, ArtifactError>;
}

#[async_trait]
pub trait WorkspacePort: Send + Sync + 'static {
    async fn open(
        &self,
        caller: &Caller,
        run_id: RunId,
    ) -> Result<Arc<dyn GitWorkspace>, ArtifactError>;
}

pub fn authorize(
    caller: Option<Caller>,
    run_id: RunId,
    access: Access,
) -> Result<Caller, ArtifactError> {
    let caller = caller
        .ok_or_else(|| ArtifactError::new(StatusCode::UNAUTHORIZED, "Authentication required."))?;
    let allowed = match (caller.principal, access) {
        (Principal::User, Access::WorkerOnly) => false,
        (Principal::User, Access::WorkerOrUser | Access::UserOnly) => true,
        (Principal::Worker { .. }, Access::UserOnly) => false,
        (Principal::Worker { run_id: worker }, Access::WorkerOnly | Access::WorkerOrUser) => {
            worker == run_id
        }
    };
    if allowed {
        Ok(caller)
    } else {
        Err(ArtifactError::new(StatusCode::FORBIDDEN, "Access denied."))
    }
}

#[async_trait]
pub trait ArtifactStorePort: Send + Sync + 'static {
    async fn write_blob(
        &self,
        caller: &Caller,
        run_id: RunId,
        bytes: &[u8],
    ) -> Result<String, ArtifactError>;
    async fn read_blob(
        &self,
        caller: &Caller,
        run_id: RunId,
        hash: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError>;
    async fn put_capture(
        &self,
        caller: &Caller,
        run_id: RunId,
        expected: &str,
        bytes: &[u8],
    ) -> Result<bool, ArtifactError>;
    async fn read_capture(
        &self,
        caller: &Caller,
        run_id: RunId,
        hash: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError>;
    async fn delete_capture(
        &self,
        caller: &Caller,
        run_id: RunId,
        hash: &str,
    ) -> Result<(), ArtifactError>;
    async fn list_historical(
        &self,
        caller: &Caller,
        run_id: RunId,
    ) -> Result<Vec<StoredArtifact>, ArtifactError>;
    async fn read_historical(
        &self,
        caller: &Caller,
        run_id: RunId,
        stage_id: &StageId,
        retry: u32,
        path: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError>;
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

pub fn archive_name_allowed(name: &str) -> bool {
    let bytes = name.as_bytes();
    let drive = bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':');
    !drive && !name.contains('\0') && validate_relative_path("filename", name).is_ok()
}
