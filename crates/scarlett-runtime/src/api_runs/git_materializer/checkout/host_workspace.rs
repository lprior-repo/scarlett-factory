use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use super::confined::{Limits, run_workspace_git};
use super::super::MaterializeError;
use super::{io_error, validate_private_workspace};

pub(crate) async fn initialize_empty(workspace: &Path) -> Result<(), MaterializeError> {
    if !workspace.is_absolute() || workspace.parent().is_none() || workspace.components().count() > 64 {
        return Err(super::destination("workspace must be a bounded absolute path"));
    }
    match fs::DirBuilder::new().mode(0o700).create(workspace) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(io_error("workspace create", error)),
    }
    let workspace = validate_private_workspace(workspace)?;
    if workspace.join(".git").exists() {
        return Ok(());
    }
    let limits = Limits::new()?;
    run_workspace_git(
        &workspace,
        &limits,
        &["init", "--quiet", "--template=", "--initial-branch=main"],
    )
    .await?;
    run_workspace_git(&workspace, &limits, &["add", "--all", "--", "."]).await?;
    commit(&workspace, &limits, "Initialize run workspace").await
}

pub(crate) async fn checkpoint_local(
    workspace: &Path,
    stage: crate::api_runs::stage_checkpoints::StageAttempt,
) -> Result<(String, String), MaterializeError> {
    let message = crate::run_start::checkout::commit_message::format(
        "Record stage checkpoint",
        None,
        &[
            ("Run-Id", &stage.run_id.to_string()),
            ("Execution", &stage.execution.to_string()),
            ("Firing", &stage.firing.to_string()),
            ("Attempt", &stage.attempt.to_string()),
        ],
    ).map_err(MaterializeError::Git)?;
    let limits = Limits::new()?;
    let parent = head(workspace, &limits).await?;
    let reference = format!("refs/heads/{}", crate::api_runs::git_materializer::run_branch(stage.run_id));
    run_workspace_git(workspace, &limits, &["update-ref", &reference, &parent]).await?;
    run_workspace_git(workspace, &limits, &["symbolic-ref", "HEAD", &reference]).await?;
    run_workspace_git(workspace, &limits, &["add", "--all", "--", "."]).await?;
    commit(workspace, &limits, &message).await?;
    Ok((parent, head(workspace, &limits).await?))
}

async fn head(workspace: &Path, limits: &Limits) -> Result<String, MaterializeError> {
    let bytes = run_workspace_git(workspace, limits, &["rev-parse", "--verify", "HEAD^{commit}"]).await?;
    let sha = std::str::from_utf8(&bytes).map_err(|_| super::git_error("invalid commit output"))?.trim();
    super::validate_sha(sha)?;
    Ok(sha.to_owned())
}

#[cfg(test)]
#[path = "host_workspace_tests.rs"]
mod tests;

async fn commit(workspace: &Path, limits: &Limits, message: &str) -> Result<(), MaterializeError> {
    run_workspace_git(
        workspace,
        limits,
        &[
            "-c",
            "user.name=Scarlett",
            "-c",
            "user.email=workflow@scarlett.invalid",
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-gpg-sign",
            "-m",
            message,
        ],
    )
    .await?;
    Ok(())
}
