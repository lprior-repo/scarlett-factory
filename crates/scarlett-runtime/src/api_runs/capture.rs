use std::path::Path;

use chrono::{DateTime, Utc};
use sqlx::{Error, PgPool};
use uuid::Uuid;

use super::blobs::{BlobError, BlobStore, RunScope};
use super::run_changes::{self, BaseCapture, ChangeState, FinalCapture};
use crate::safe_git::{self, CaptureError, WorkspaceCapture};

const NO_COMMIT: &str = "The workspace repository has no commits yet.";

fn storage_error(error: BlobError) -> Error {
    match error {
        BlobError::Database(error) => error,
        BlobError::InvalidEntry
        | BlobError::RunDeleted
        | BlobError::RunNotFound
        | BlobError::NotOwned => Error::Protocol("artifact blob storage rejected capture".into()),
    }
}

fn detail(error: &CaptureError) -> String {
    match error {
        CaptureError::Gone => "The workspace directory is gone.".to_owned(),
        CaptureError::NotRepository => "The workspace is not a repository of its own.".to_owned(),
        CaptureError::Git(message) => format!("Run capture failed: {message}"),
    }
}

pub async fn capture_base(pool: &PgPool, run_id: Uuid, workspace: &Path) -> Result<(), Error> {
    let Some((org, project)) = run_changes::scope_for(pool, run_id).await? else {
        return Ok(());
    };
    if run_changes::get(pool, &org, &project, run_id)
        .await?
        .is_some_and(|change| change.base_state != ChangeState::Pending)
    {
        return Ok(());
    }
    let capture = match safe_git::head(workspace).await {
        Ok(Some(sha)) => BaseCapture::Captured(sha),
        Ok(None) => BaseCapture::Unavailable(NO_COMMIT.to_owned()),
        Err(error) => BaseCapture::Unavailable(detail(&error)),
    };
    run_changes::record_base(pool, run_id, &capture).await
}

pub async fn capture_final(pool: &PgPool, run_id: Uuid, workspace: &Path) -> Result<bool, Error> {
    let Some((org, project)) = run_changes::scope_for(pool, run_id).await? else {
        return Ok(true);
    };
    let concluded_at = sqlx::query_scalar::<_, DateTime<Utc>>(
        "SELECT COALESCE(r.finished_at, clock_timestamp()) FROM public.scarlett_api_runs api
         JOIN flow.run r ON r.run_id = api.run_id
         WHERE api.org = $1 AND api.project_id = $2 AND api.run_id = $3",
    )
    .bind(&org)
    .bind(&project)
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    let Some(change) = run_changes::get(pool, &org, &project, run_id).await? else {
        let detail = "Run change state was not initialized.";
        run_changes::record_final(pool, run_id, &FinalCapture::Unavailable(detail.to_owned()))
            .await?;
        return Ok(true);
    };
    if change.final_state != ChangeState::Pending {
        return Ok(true);
    }
    let base = match change.base_state {
        ChangeState::Captured => change
            .base_commit
            .ok_or_else(|| Error::Protocol("captured run base is missing its commit".into()))?,
        ChangeState::Pending => {
            let detail = "Run base commit was not captured.";
            run_changes::record_base(pool, run_id, &BaseCapture::Unavailable(detail.to_owned()))
                .await?;
            run_changes::record_final(pool, run_id, &FinalCapture::Unavailable(detail.to_owned()))
                .await?;
            return Ok(true);
        }
        ChangeState::Unavailable => {
            let detail = "Run base commit is not available.";
            run_changes::record_final(pool, run_id, &FinalCapture::Unavailable(detail.to_owned()))
                .await?;
            return Ok(true);
        }
    };
    let capture = match safe_git::capture(workspace, &base, &safe_git::fabro_limits()).await {
        Err(error) => FinalCapture::Unavailable(detail(&error)),
        Ok(WorkspaceCapture { head: None, .. }) => FinalCapture::Unavailable(NO_COMMIT.to_owned()),
        Ok(WorkspaceCapture {
            head: Some(sha),
            patch,
            truncated,
        }) => {
            let diff = BlobStore::new(pool.clone())
                .write(RunScope::new(&org, &project, run_id), &patch)
                .await
                .map_err(storage_error)?;
            FinalCapture::Captured {
                sha,
                diff,
                concluded_at,
                truncated,
            }
        }
    };
    run_changes::record_final(pool, run_id, &capture).await?;
    Ok(true)
}
