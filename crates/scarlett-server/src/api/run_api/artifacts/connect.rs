use std::path::{Component, Path};
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::StatusCode;
use jiff::Timestamp;
use scarlett_runtime::api_runs::blobs::{
    ArtifactKey, BlobError, BlobHash, BlobStore, CaptureSource as StoredCaptureSource, RunScope,
};
use scarlett_runtime::api_runs::run_changes::{self, ChangeState};
use scarlett_runtime::api_runs::{self, ApiRunError, Scope};
use sqlx::PgPool;

use super::git::{CheckoutError, LocalCheckout};
use super::ports::{
    ArtifactError, ArtifactStorePort, BaseCommit, BaseCommitPort, Caller, Capture, CaptureSource,
    FinalDiff, FinalDiffPort, FinalDiffResult, RunId, RunPort, RunProjection, StageId,
    StoredArtifact, StoredPatch, WorkspacePort,
};
use super::{ArtifactState, files};

pub(crate) fn state(pool: PgPool) -> ArtifactState {
    let store = Arc::new(PgStore::new(pool.clone()));
    ArtifactState {
        runs: Arc::new(PgRuns::new(pool.clone())),
        store: store.clone(),
        bases: store.clone(),
        final_diffs: store.clone(),
        workspaces: Arc::new(PgWorkspaces::new(pool)),
        files_in_flight: files::FilesInFlight::default(),
    }
}

fn scope(caller: &Caller) -> Result<Scope, ArtifactError> {
    Scope::new(caller.org.as_ref(), caller.project_key())
        .map_err(|_| ArtifactError::internal("Artifact caller scope is invalid."))
}

fn run_scope<'a>(scope: &'a Scope, run_id: RunId) -> RunScope<'a> {
    RunScope::new(scope.org(), scope.project(), run_id.uuid())
}

fn database_error(error: impl std::fmt::Display) -> ArtifactError {
    tracing::error!(%error, "Artifact database operation failed");
    ArtifactError::internal("Artifact storage failed.")
}

fn blob_error(error: BlobError) -> ArtifactError {
    match error {
        BlobError::RunDeleted | BlobError::RunNotFound => ArtifactError::run_not_found(),
        BlobError::Database(error) => database_error(error),
        BlobError::InvalidEntry | BlobError::NotOwned => {
            ArtifactError::internal("Artifact storage returned invalid data.")
        }
    }
}

fn blob_hash(value: &str) -> Result<BlobHash, ArtifactError> {
    value
        .parse()
        .map_err(|_| ArtifactError::internal("Artifact storage returned an invalid hash."))
}

fn stage_id(value: &str) -> Result<StageId, ArtifactError> {
    StageId::parse(value)
        .map_err(|_| ArtifactError::internal("Artifact storage returned an invalid stage."))
}

fn capture_source(source: StoredCaptureSource) -> CaptureSource {
    match source {
        StoredCaptureSource::Blob => CaptureSource::Blob,
        StoredCaptureSource::Object => CaptureSource::Object,
    }
}

struct PgStore {
    blobs: BlobStore,
    pool: PgPool,
}

impl PgStore {
    fn new(pool: PgPool) -> Self {
        Self {
            blobs: BlobStore::new(pool.clone()),
            pool,
        }
    }

    async fn changes(
        &self,
        caller: &Caller,
        run_id: RunId,
    ) -> Result<Option<run_changes::RunChange>, ArtifactError> {
        let scope = scope(caller)?;
        run_changes::get(&self.pool, scope.org(), scope.project(), run_id.uuid())
            .await
            .map_err(database_error)
    }
}

#[async_trait]
impl ArtifactStorePort for PgStore {
    async fn write_blob(
        &self,
        caller: &Caller,
        run_id: RunId,
        bytes: &[u8],
    ) -> Result<String, ArtifactError> {
        let scope = scope(caller)?;
        self.blobs
            .write(run_scope(&scope, run_id), bytes)
            .await
            .map(|hash| hash.as_str().to_owned())
            .map_err(blob_error)
    }

    async fn read_blob(
        &self,
        caller: &Caller,
        run_id: RunId,
        hash: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError> {
        let scope = scope(caller)?;
        let Ok(hash) = hash.parse::<BlobHash>() else {
            return Ok(None);
        };
        self.blobs
            .read(run_scope(&scope, run_id), &hash)
            .await
            .map_err(blob_error)
    }

    async fn put_capture(
        &self,
        caller: &Caller,
        run_id: RunId,
        expected: &str,
        bytes: &[u8],
    ) -> Result<bool, ArtifactError> {
        let scope = scope(caller)?;
        self.blobs
            .put_capture(run_scope(&scope, run_id), &blob_hash(expected)?, bytes)
            .await
            .map_err(blob_error)
    }

    async fn read_capture(
        &self,
        caller: &Caller,
        run_id: RunId,
        hash: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError> {
        let scope = scope(caller)?;
        self.blobs
            .read_capture(run_scope(&scope, run_id), &blob_hash(hash)?)
            .await
            .map_err(blob_error)
    }

    async fn delete_capture(
        &self,
        caller: &Caller,
        run_id: RunId,
        hash: &str,
    ) -> Result<(), ArtifactError> {
        let scope = scope(caller)?;
        self.blobs
            .delete_capture(run_scope(&scope, run_id), &blob_hash(hash)?)
            .await
            .map_err(blob_error)
    }

    async fn list_historical(
        &self,
        caller: &Caller,
        run_id: RunId,
    ) -> Result<Vec<StoredArtifact>, ArtifactError> {
        let scope = scope(caller)?;
        let entries = self
            .blobs
            .list_historical(run_scope(&scope, run_id))
            .await
            .map_err(blob_error)?;
        entries
            .into_iter()
            .map(|entry| {
                Ok(StoredArtifact {
                    stage_id: stage_id(&entry.key.stage_id)?,
                    retry: entry.key.retry,
                    relative_path: entry.key.relative_path,
                    size: entry.size,
                })
            })
            .collect()
    }

    async fn read_historical(
        &self,
        caller: &Caller,
        run_id: RunId,
        stage: &StageId,
        retry: u32,
        path: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError> {
        let scope = scope(caller)?;
        let key = ArtifactKey {
            stage_id: stage.to_string(),
            retry,
            relative_path: path.to_owned(),
        };
        self.blobs
            .read_historical(run_scope(&scope, run_id), &key)
            .await
            .map_err(blob_error)
    }
}

#[async_trait]
impl BaseCommitPort for PgStore {
    async fn base_commit(
        &self,
        caller: &Caller,
        run_id: RunId,
    ) -> Result<Option<BaseCommit>, ArtifactError> {
        let Some(change) = self.changes(caller, run_id).await? else {
            return Ok(Some(BaseCommit::Unavailable));
        };
        match change.base_state {
            ChangeState::Pending => Ok(None),
            ChangeState::Unavailable => Ok(Some(BaseCommit::Unavailable)),
            ChangeState::Captured => change
                .base_commit
                .map(|sha| Some(BaseCommit::Captured(sha)))
                .ok_or_else(|| ArtifactError::internal("Captured run base is missing its SHA.")),
        }
    }
}

#[async_trait]
impl FinalDiffPort for PgStore {
    async fn final_diff(
        &self,
        caller: &Caller,
        run_id: RunId,
    ) -> Result<Option<FinalDiffResult>, ArtifactError> {
        let Some(change) = self.changes(caller, run_id).await? else {
            return Ok(Some(FinalDiffResult::Unavailable));
        };
        match change.final_state {
            ChangeState::Pending => Ok(None),
            ChangeState::Unavailable => Ok(Some(FinalDiffResult::Unavailable)),
            ChangeState::Captured => {
                let hash = change.final_diff_hash.ok_or_else(|| {
                    ArtifactError::internal("Captured run diff is missing its blob hash.")
                })?;
                let concluded = change.concluded_at.ok_or_else(|| {
                    ArtifactError::internal("Captured run diff is missing its conclusion time.")
                })?;
                let nanos = i32::try_from(concluded.timestamp_subsec_nanos())
                    .map_err(|_| ArtifactError::internal("Run conclusion time is invalid."))?;
                let concluded_at = Timestamp::new(concluded.timestamp(), nanos)
                    .map_err(|_| ArtifactError::internal("Run conclusion time is invalid."))?;
                Ok(Some(FinalDiffResult::Captured(FinalDiff {
                    patch: StoredPatch::Blob(hash.as_str().to_owned()),
                    final_sha: change.final_sha,
                    concluded_at,
                    truncated: change.final_truncated,
                    patch_cut: change.final_patch_cut,
                    content_unavailable: change.final_content_unavailable,
                    ignored_content_present: change.final_ignored_content_present,
                })))
            }
        }
    }
}

struct PgRuns {
    pool: PgPool,
}

impl PgRuns {
    fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn load(&self, caller: &Caller, run_id: RunId) -> Result<RunProjection, ArtifactError> {
        let scope = scope(caller)?;
        let (stage_ids, boundary_nodes) = {
            let loaded = api_runs::stages::load(&self.pool, &scope, run_id.uuid())
                .await
                .map_err(database_error)?
                .ok_or_else(ArtifactError::run_not_found)?;
            let stage_ids: Vec<String> = loaded
                .projection
                .stages
                .iter()
                .map(|stage| stage.id.clone())
                .collect();
            let boundary_nodes: Vec<String> = loaded
                .graph()
                .map_err(database_error)?
                .nodes
                .iter()
                .filter(|node| matches!(node.kind.as_str(), "noop" | "publish"))
                .map(|node| node.name.clone())
                .collect();
            (stage_ids, boundary_nodes)
        };
        let run = api_runs::get(&self.pool, &scope, run_id.uuid())
            .await
            .map_err(|error| match error {
                ApiRunError::NotFound => ArtifactError::run_not_found(),
                other => database_error(other),
            })?;
        let captures = BlobStore::new(self.pool.clone())
            .list_captures(run_scope(&scope, run_id))
            .await
            .map_err(blob_error)?;
        let captures = captures
            .into_iter()
            .map(|capture| {
                Ok(Capture {
                    stage_id: stage_id(&capture.stage_id)?,
                    retry: capture.retry,
                    relative_path: capture.relative_path,
                    hash: capture.hash.as_str().to_owned(),
                    size: capture.size,
                    source: capture_source(capture.source),
                })
            })
            .collect::<Result<Vec<_>, ArtifactError>>()?;
        let stages = stage_ids
            .iter()
            .map(|id| stage_id(id))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(RunProjection {
            stages,
            boundary_nodes,
            captures,
            archived: run.archived_at.is_some(),
        })
    }
}

#[async_trait]
impl RunPort for PgRuns {
    async fn projection(
        &self,
        caller: Caller,
        run_id: RunId,
    ) -> Result<RunProjection, ArtifactError> {
        self.load(&caller, run_id).await
    }

    async fn confirm_after_capture(
        &self,
        caller: Caller,
        run_id: RunId,
    ) -> Result<Option<RunProjection>, ArtifactError> {
        match self.load(&caller, run_id).await {
            Ok(projection) => Ok(Some(projection)),
            Err(error) if error.status == StatusCode::NOT_FOUND => Ok(None),
            Err(error) => Err(error),
        }
    }
}

struct PgWorkspaces {
    pool: PgPool,
}

impl PgWorkspaces {
    fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn checkout_error(error: CheckoutError) -> ArtifactError {
    match error {
        CheckoutError::Gone => {
            ArtifactError::not_available("Run workspace is no longer available.")
        }
        CheckoutError::NotCheckout | CheckoutError::Outside => {
            ArtifactError::workspace_unavailable("Run workspace is not a readable checkout.")
        }
        CheckoutError::Git(error) => {
            tracing::error!(%error, "Run workspace Git initialization failed");
            ArtifactError::workspace_unavailable("Run workspace could not be opened.")
        }
    }
}

fn workspace_path(value: &str) -> Result<&Path, ArtifactError> {
    let path = Path::new(value);
    let valid = path.is_absolute()
        && path
            .components()
            .all(|component| !matches!(component, Component::ParentDir | Component::CurDir));
    if valid {
        Ok(path)
    } else {
        Err(ArtifactError::internal(
            "Stored run workspace path is invalid.",
        ))
    }
}

#[async_trait]
impl WorkspacePort for PgWorkspaces {
    async fn open(
        &self,
        caller: &Caller,
        run_id: RunId,
    ) -> Result<Arc<dyn super::git::GitWorkspace>, ArtifactError> {
        let scope = scope(caller)?;
        api_runs::get(&self.pool, &scope, run_id.uuid())
            .await
            .map_err(|error| match error {
                ApiRunError::NotFound => ArtifactError::run_not_found(),
                other => database_error(other),
            })?;
        let reference = sqlx::query_scalar::<_, String>(
            "SELECT s.sandbox_ref
             FROM flow.run r
             JOIN flow.scope s ON s.run_id = r.run_id AND s.shard = r.shard
             WHERE r.run_id = $1 AND r.project_id = $2
               AND EXISTS (SELECT 1 FROM public.scarlett_api_runs m
                           WHERE m.org = $3 AND m.project_id = $2 AND m.run_id = r.run_id)
               AND s.state IN ('held', 'releasing') AND s.sandbox_ref IS NOT NULL
             ORDER BY s.execution DESC, s.scope DESC, s.instance DESC
             LIMIT 1",
        )
        .bind(run_id.uuid())
        .bind(scope.project())
        .bind(scope.org())
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?
        .ok_or_else(|| ArtifactError::not_available("Run workspace is not available."))?;
        let checkout = LocalCheckout::open(workspace_path(&reference)?, &[])
            .await
            .map_err(checkout_error)?;
        Ok(Arc::new(checkout))
    }
}
