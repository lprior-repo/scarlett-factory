use std::path::Path;

use chrono::{DateTime, Utc};
use sqlx::{Error, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::blobs::{BlobError, BlobStore, RunScope};
use super::run_changes::{self, BaseCapture, ChangeState, FinalCapture};
use super::run_lineage::{self, FinalLineage, LineageError};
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

fn lineage_error(error: LineageError) -> Error {
    match error {
        LineageError::Database(error) => error,
        other => Error::Protocol(other.to_string()),
    }
}

fn detail(error: &CaptureError) -> String {
    match error {
        CaptureError::Gone => "The workspace directory is gone.".to_owned(),
        CaptureError::NotRepository => "The workspace is not a repository of its own.".to_owned(),
        CaptureError::Git(message) => format!("Run capture failed: {message}"),
    }
}

async fn has_base_lineage(
    transaction: &mut Transaction<'_, Postgres>,
    org: &str,
    project: &str,
    run_id: Uuid,
) -> Result<bool, Error> {
    let installed: bool =
        sqlx::query_scalar("SELECT to_regclass('public.scarlett_api_run_lineage') IS NOT NULL")
            .fetch_one(&mut *transaction)
            .await?;
    if !installed {
        return Ok(false);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_run_lineage
         WHERE org_id = $1 AND project_id = $2 AND run_id = $3)",
    )
    .bind(org)
    .bind(project)
    .bind(run_id)
    .fetch_one(&mut *transaction)
    .await
}

fn concluded(value: DateTime<Utc>) -> Result<jiff::Timestamp, Error> {
    jiff::Timestamp::from_millisecond(value.timestamp_millis())
        .map_err(|error| Error::Protocol(error.to_string()))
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

async fn unavailable_final(
    transaction: &mut Transaction<'_, Postgres>,
    run_id: Uuid,
    reason: &str,
) -> Result<(), Error> {
    run_changes::record_final_within(
        transaction,
        run_id,
        &FinalCapture::Unavailable(reason.to_owned()),
    )
    .await
}

pub async fn capture_final(pool: &PgPool, run_id: Uuid, workspace: &Path) -> Result<bool, Error> {
    let Some((org, project)) = run_changes::scope_for(pool, run_id).await? else {
        return Ok(true);
    };
    let mut transaction = pool.begin().await?;
    let concluded_at = sqlx::query_scalar::<_, DateTime<Utc>>(
        "SELECT COALESCE(r.finished_at, clock_timestamp()) FROM public.scarlett_api_runs api
         JOIN flow.run r ON r.run_id = api.run_id
         WHERE api.org = $1 AND api.project_id = $2 AND api.run_id = $3",
    )
    .bind(&org)
    .bind(&project)
    .bind(run_id)
    .fetch_one(&mut *transaction)
    .await?;
    let Some(change) = run_changes::get_within(&mut transaction, &org, &project, run_id).await?
    else {
        unavailable_final(
            &mut transaction,
            run_id,
            "Run change state was not initialized.",
        )
        .await?;
        transaction.commit().await?;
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
            run_changes::record_base_within(
                &mut transaction,
                run_id,
                &BaseCapture::Unavailable(detail.to_owned()),
            )
            .await?;
            unavailable_final(&mut transaction, run_id, detail).await?;
            transaction.commit().await?;
            return Ok(true);
        }
        ChangeState::Unavailable => {
            unavailable_final(
                &mut transaction,
                run_id,
                "Run base commit is not available.",
            )
            .await?;
            transaction.commit().await?;
            return Ok(true);
        }
    };
    let scope = RunScope::new(&org, &project, run_id);
    match safe_git::capture(workspace, &base, &safe_git::fabro_limits()).await {
        Err(error) => {
            unavailable_final(&mut transaction, run_id, &detail(&error)).await?;
        }
        Ok(WorkspaceCapture { head: None, .. }) => {
            unavailable_final(&mut transaction, run_id, NO_COMMIT).await?;
        }
        Ok(WorkspaceCapture {
            head: Some(sha),
            patch,
            truncated,
            patch_cut,
            content_unavailable,
            ignored_content_present,
        }) => {
            let diff = BlobStore::new(pool.clone())
                .write_within(&mut transaction, scope, &patch)
                .await
                .map_err(storage_error)?;
            let capture = FinalCapture::Captured {
                sha: sha.clone(),
                diff: diff.clone(),
                concluded_at,
                truncated,
                patch_cut,
                content_unavailable,
                ignored_content_present,
            };
            run_changes::record_final_within(&mut transaction, run_id, &capture).await?;
            if has_base_lineage(&mut transaction, &org, &project, run_id).await? {
                run_lineage::record_final(
                    &mut transaction,
                    org,
                    project,
                    run_id,
                    &FinalLineage {
                        final_sha: sha,
                        final_diff_hash: diff.as_str().to_owned(),
                        final_state: ChangeState::Captured.as_str().to_owned(),
                        final_truncated: truncated,
                        concluded_at: concluded(concluded_at)?,
                    },
                )
                .await
                .map_err(lineage_error)?;
            }
        }
    }
    transaction.commit().await?;
    Ok(true)
}
