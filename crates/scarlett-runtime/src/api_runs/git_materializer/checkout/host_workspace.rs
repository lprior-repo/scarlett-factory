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
    let limits = Limits::new()?;
    if workspace.join(".git").exists() {
        run_workspace_git(&workspace, &limits, &["rev-parse", "--verify", "HEAD"]).await?;
        return Ok(());
    }
    run_workspace_git(
        &workspace,
        &limits,
        &["init", "--quiet", "--template=", "--initial-branch=main"],
    )
    .await?;
    run_workspace_git(&workspace, &limits, &["add", "--all", "--", "."]).await?;
    commit(&workspace, &limits, "Initialize run workspace").await
}

pub(crate) async fn checkpoint_local(workspace: &Path) -> Result<(), MaterializeError> {
    let limits = Limits::new()?;
    run_workspace_git(workspace, &limits, &["add", "--all", "--", "."]).await?;
    commit(workspace, &limits, "Record dry-run checkpoint").await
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
