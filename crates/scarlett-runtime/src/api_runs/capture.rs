use std::path::Path;

use chrono::{DateTime, Utc};
use sqlx::{Error, PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::Scope;
use super::blobs::{BlobError, BlobStore, RunScope};
use super::git_materializer::{self, MaterializeError, PinnedProvenance};
use super::run_changes::{self, BaseCapture, ChangeState, FinalCapture};
use super::run_lineage::{self, LineageError, VerifiedLineage};
use crate::safe_git::{self, CaptureError, WorkspaceCapture};

const NO_COMMIT: &str = "The workspace repository has no commits yet.";
const MAX_DETAIL: usize = 512;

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

fn materialize_error(error: MaterializeError) -> Error {
    match error {
        MaterializeError::Database(error) => error,
        other => Error::Protocol(other.to_string()),
    }
}

async fn pinned_base(
    pool: &PgPool,
    org: &str,
    project: &str,
    run_id: Uuid,
) -> Result<Option<PinnedProvenance>, Error> {
    let installed: bool =
        sqlx::query_scalar("SELECT to_regclass('public.scarlett_api_run_provenance') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if !installed {
        return Ok(None);
    }
    let scope = Scope::new(org, project).map_err(|error| Error::Protocol(error.to_string()))?;
    git_materializer::get_provenance(pool, &scope, run_id)
        .await
        .map_err(materialize_error)
}

pub(crate) async fn pinned_for_run(
    pool: &PgPool,
    run_id: Uuid,
) -> Result<Option<(Scope, PinnedProvenance)>, Error> {
    let Some((org, project)) = run_changes::scope_for(pool, run_id).await? else {
        return Ok(None);
    };
    let Some(pin) = pinned_base(pool, &org, &project, run_id).await? else {
        return Ok(None);
    };
    let scope = Scope::new(&org, &project).map_err(|error| Error::Protocol(error.to_string()))?;
    Ok(Some((scope, pin)))
}

pub(crate) async fn record_pinned_failure(
    pool: &PgPool,
    run_id: Uuid,
    pin: &PinnedProvenance,
    reason: &str,
) -> Result<(), Error> {
    let unavailable = pinned_unavailable(pin, reason);
    run_changes::record_base(pool, run_id, &unavailable).await?;
    Ok(())
}

fn pinned_unavailable(pin: &PinnedProvenance, reason: &str) -> BaseCapture {
    let prefix = format!(
        "Pinned base commit {} could not be verified: ",
        pin.base_commit
    );
    let mut end = reason.len().min(MAX_DETAIL.saturating_sub(prefix.len()));
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    BaseCapture::Unavailable(format!("{prefix}{}", reason[..end].trim_end()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BaseCaptureOutcome {
    Accepted,
    PinnedCheckoutRejected,
}

fn detail(error: &CaptureError) -> String {
    match error {
        CaptureError::Gone => "The workspace directory is gone.".to_owned(),
        CaptureError::NotRepository => "The workspace is not a repository of its own.".to_owned(),
        CaptureError::Git(message) => format!("Run capture failed: {message}"),
    }
}

pub async fn capture_base(
    pool: &PgPool,
    run_id: Uuid,
    workspace: &Path,
) -> Result<BaseCaptureOutcome, Error> {
    let Some((org, project)) = run_changes::scope_for(pool, run_id).await? else {
        return Ok(BaseCaptureOutcome::Accepted);
    };
    if let Some(change) = run_changes::get(pool, &org, &project, run_id).await?
        && change.base_state != ChangeState::Pending
    {
        if change.base_state == ChangeState::Unavailable
            && pinned_base(pool, &org, &project, run_id).await?.is_some()
        {
            return Ok(BaseCaptureOutcome::PinnedCheckoutRejected);
        }
        return Ok(BaseCaptureOutcome::Accepted);
    }
    let capture = match safe_git::head(workspace).await {
        Ok(Some(sha)) => BaseCapture::Captured(sha),
        Ok(None) => BaseCapture::Unavailable(NO_COMMIT.to_owned()),
        Err(error) => BaseCapture::Unavailable(detail(&error)),
    };
    let Some(pin) = pinned_base(pool, &org, &project, run_id).await? else {
        run_changes::record_base(pool, run_id, &capture).await?;
        return Ok(BaseCaptureOutcome::Accepted);
    };
    let sha = match &capture {
        BaseCapture::Captured(sha) => sha,
        BaseCapture::Unavailable(reason) => {
            let unavailable = pinned_unavailable(&pin, reason);
            run_changes::record_base(pool, run_id, &unavailable).await?;
            return Ok(BaseCaptureOutcome::PinnedCheckoutRejected);
        }
    };
    if !sha.eq_ignore_ascii_case(&pin.base_commit) {
        let mismatch = BaseCapture::Unavailable(format!(
            "Checked out commit {sha} does not match pinned base commit {}.",
            pin.base_commit
        ));
        run_changes::record_base(pool, run_id, &mismatch).await?;
        return Ok(BaseCaptureOutcome::PinnedCheckoutRejected);
    }
    let lineage = VerifiedLineage {
        repository: pin.repository,
        base_branch: pin.base_branch,
        base_commit: sha.clone(),
        run_branch: pin.run_branch,
    };
    let mut transaction = pool.begin().await?;
    run_changes::record_base_within(&mut transaction, run_id, &capture).await?;
    let recorded = run_changes::get_within(&mut transaction, &org, &project, run_id)
        .await?
        .ok_or_else(|| Error::Protocol("run change state disappeared during capture".into()))?;
    if recorded.base_state != ChangeState::Captured
        || recorded.base_commit.as_deref() != Some(sha.as_str())
    {
        transaction.commit().await?;
        return Ok(if recorded.base_state == ChangeState::Unavailable {
            BaseCaptureOutcome::PinnedCheckoutRejected
        } else {
            BaseCaptureOutcome::Accepted
        });
    }
    run_lineage::record_base(&mut transaction, &org, &project, run_id, &lineage)
        .await
        .map_err(lineage_error)?;
    transaction.commit().await?;
    Ok(BaseCaptureOutcome::Accepted)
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
    match safe_git::capture(workspace, &base, &safe_git::run_api_limits()).await {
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
                sha,
                diff,
                concluded_at,
                truncated,
                patch_cut,
                content_unavailable,
                ignored_content_present,
            };
            run_changes::record_final_within(&mut transaction, run_id, &capture).await?;
        }
    }
    transaction.commit().await?;
    Ok(true)
}
