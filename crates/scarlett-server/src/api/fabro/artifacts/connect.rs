use std::sync::Arc;

use async_trait::async_trait;
use axum::http::HeaderMap;
use scarlett_runtime::api_runs::blobs::{ArtifactKey, BlobError, BlobHash, BlobStore};
use sqlx::PgPool;

use super::ArtifactState;
use super::files::FilesInFlight;
use super::git::GitWorkspace;
use super::ports::{
    ArtifactError, ArtifactStorePort, BaseCommitPort, Caller, FinalDiff, FinalDiffPort,
    PrincipalPort, ProjectId, RunId, RunPort, RunProjection, StageId, StoredArtifact,
    WorkspacePort,
};

pub(crate) fn state(pool: PgPool) -> ArtifactState {
    let unconnected = Arc::new(Unconnected);
    ArtifactState {
        runs: unconnected.clone(),
        principals: unconnected.clone(),
        store: Arc::new(StoredBlobs(BlobStore::new(pool))),
        bases: unconnected.clone(),
        final_diffs: unconnected.clone(),
        workspaces: unconnected,
        files_in_flight: FilesInFlight::default(),
    }
}

struct Unconnected;

#[async_trait]
impl PrincipalPort for Unconnected {
    async fn caller(&self, _headers: &HeaderMap) -> Result<Option<Caller>, ArtifactError> {
        Err(ArtifactError::unconnected(
            "Project access is not connected.",
        ))
    }
}

#[async_trait]
impl RunPort for Unconnected {
    async fn projection(
        &self,
        _caller: Caller,
        _run_id: RunId,
    ) -> Result<RunProjection, ArtifactError> {
        Err(ArtifactError::unconnected("Run records are not connected."))
    }

    async fn confirm_after_capture(
        &self,
        _caller: Caller,
        _run_id: RunId,
    ) -> Result<Option<RunProjection>, ArtifactError> {
        Err(ArtifactError::unconnected("Run records are not connected."))
    }
}

#[async_trait]
impl BaseCommitPort for Unconnected {
    async fn base_commit(
        &self,
        _project: ProjectId,
        _run_id: RunId,
    ) -> Result<Option<String>, ArtifactError> {
        Err(ArtifactError::unconnected(
            "Run base commits are not connected.",
        ))
    }
}

#[async_trait]
impl FinalDiffPort for Unconnected {
    async fn final_diff(
        &self,
        _project: ProjectId,
        _run_id: RunId,
    ) -> Result<Option<FinalDiff>, ArtifactError> {
        Err(ArtifactError::unconnected(
            "Run final diffs are not connected.",
        ))
    }
}

#[async_trait]
impl WorkspacePort for Unconnected {
    async fn open(
        &self,
        _project: ProjectId,
        _run_id: RunId,
    ) -> Result<Arc<dyn GitWorkspace>, ArtifactError> {
        Err(ArtifactError::unconnected(
            "Run workspaces are not connected.",
        ))
    }
}

pub(crate) struct StoredBlobs(pub BlobStore);

impl StoredBlobs {
    fn key(stage_id: &StageId, retry: u32, path: &str) -> ArtifactKey {
        ArtifactKey {
            stage_id: stage_id.to_string(),
            retry,
            relative_path: path.to_owned(),
        }
    }
}

fn digest(hash: &str) -> Result<BlobHash, ArtifactError> {
    hash.parse()
        .map_err(|_| ArtifactError::bad_request("Invalid blob hash."))
}

fn storage(run_id: RunId, error: &BlobError) -> ArtifactError {
    if matches!(error, BlobError::RunDeleted) {
        return ArtifactError::run_not_found();
    }
    let kind = match error {
        BlobError::Database(_) => "database",
        BlobError::InvalidEntry => "invalid_entry",
        BlobError::RunDeleted => "run_deleted",
        BlobError::NotOwned => "not_owned",
    };
    tracing::error!(%run_id, kind, "Run artifact storage failed");
    ArtifactError::internal("Artifact storage failed.")
}

#[async_trait]
impl ArtifactStorePort for StoredBlobs {
    async fn write_blob(&self, run_id: RunId, bytes: &[u8]) -> Result<String, ArtifactError> {
        self.0
            .write(run_id.uuid(), bytes)
            .await
            .map(|hash| hash.to_string())
            .map_err(|error| storage(run_id, &error))
    }

    async fn read_blob(
        &self,
        run_id: RunId,
        hash: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError> {
        self.0
            .read(run_id.uuid(), &digest(hash)?)
            .await
            .map_err(|error| storage(run_id, &error))
    }

    async fn put_capture(
        &self,
        run_id: RunId,
        expected: &str,
        bytes: &[u8],
    ) -> Result<bool, ArtifactError> {
        self.0
            .put_capture(run_id.uuid(), &digest(expected)?, bytes)
            .await
            .map_err(|error| storage(run_id, &error))
    }

    async fn read_capture(
        &self,
        run_id: RunId,
        hash: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError> {
        self.0
            .read_capture(run_id.uuid(), &digest(hash)?)
            .await
            .map_err(|error| storage(run_id, &error))
    }

    async fn delete_capture(&self, run_id: RunId, hash: &str) -> Result<(), ArtifactError> {
        self.0
            .delete_capture(run_id.uuid(), &digest(hash)?)
            .await
            .map_err(|error| storage(run_id, &error))
    }

    async fn list_historical(&self, run_id: RunId) -> Result<Vec<StoredArtifact>, ArtifactError> {
        let entries = self
            .0
            .list_historical(run_id.uuid())
            .await
            .map_err(|error| storage(run_id, &error))?;
        entries
            .into_iter()
            .map(|entry| {
                Ok(StoredArtifact {
                    stage_id: StageId::parse(&entry.key.stage_id)
                        .map_err(|_| storage(run_id, &BlobError::InvalidEntry))?,
                    retry: entry.key.retry,
                    relative_path: entry.key.relative_path,
                    size: entry.size,
                })
            })
            .collect()
    }

    async fn read_historical(
        &self,
        run_id: RunId,
        stage_id: &StageId,
        retry: u32,
        path: &str,
    ) -> Result<Option<Vec<u8>>, ArtifactError> {
        self.0
            .read_historical(run_id.uuid(), &Self::key(stage_id, retry, path))
            .await
            .map_err(|error| storage(run_id, &error))
    }
}
