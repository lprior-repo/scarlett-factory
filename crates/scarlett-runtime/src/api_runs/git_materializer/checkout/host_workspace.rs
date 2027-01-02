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
    let message = crate::run_start::checkout::commit_message::format(
        "Initialize run workspace", None, &[],
    ).map_err(MaterializeError::Git)?;
    commit(&workspace, &limits, &message).await
}

pub(crate) async fn checkpoint_local(
    workspace: &Path,
    stage: crate::api_runs::stage_checkpoints::StageAttempt,
    message: Option<&str>,
) -> Result<(String, String), MaterializeError> {
    checkpoint_with_identity(workspace, stage, message, None).await
}

pub(crate) async fn checkpoint_with_identity(
    workspace: &Path,
    stage: crate::api_runs::stage_checkpoints::StageAttempt,
    message: Option<&str>,
    identity: Option<(&str, &str)>,
) -> Result<(String, String), MaterializeError> {
    if let Some(checkpoint) = find_checkpoint(workspace, stage).await? {
        return Ok(checkpoint);
    }
    let message = match message {
        Some(message) => checkpoint_message_append(stage, message)?,
        None => checkpoint_message(stage)?,
    };
    let limits = Limits::new()?;
    let parent = head(workspace, &limits).await?;
    let reference = format!("refs/heads/{}", crate::api_runs::git_materializer::run_branch(stage.run_id));
    run_workspace_git(workspace, &limits, &["update-ref", &reference, &parent]).await?;
    run_workspace_git(workspace, &limits, &["symbolic-ref", "HEAD", &reference]).await?;
    run_workspace_git(workspace, &limits, &["add", "--all", "--", "."]).await?;
    commit_with_identity(workspace, &limits, &message, identity).await?;
    Ok((parent, head(workspace, &limits).await?))
}

pub(crate) async fn find_checkpoint(workspace: &Path, stage: crate::api_runs::stage_checkpoints::StageAttempt) -> Result<Option<(String, String)>, MaterializeError> {
    let limits = Limits::new()?;
    let bytes = run_workspace_git(workspace, &limits, &["log", "-1000", "--format=%H%x00%P%x00%B%x00"]).await?;
    let log = std::str::from_utf8(&bytes).map_err(|_| super::git_error("invalid commit log"))?;
    let expected = checkpoint_message(stage)?;
    let legacy = checkpoint_message_legacy(stage)?;
    let mut fields = log.split('\0');
    while let (Some(sha), Some(parents), Some(message)) = (fields.next(), fields.next(), fields.next()) {
        let suffix = legacy.strip_prefix("Record stage checkpoint\n\n")
            .ok_or_else(|| super::git_error("invalid checkpoint message"))?;
        let custom = message.trim_end().strip_suffix(suffix.trim_end())
            .is_some_and(|prefix| prefix.ends_with('\n'));
        if message.trim_end() != expected.trim_end() && !custom {
            continue;
        }
        let sha = sha.trim();
        let parent = parents.trim();
        super::validate_sha(sha)?;
        super::validate_sha(parent)?;
        return Ok(Some((parent.to_owned(), sha.to_owned())));
    }
    Ok(None)
}

fn checkpoint_message_append(stage: crate::api_runs::stage_checkpoints::StageAttempt, message: &str) -> Result<String, MaterializeError> {
    let mut message = message.to_owned();
    for (key, value) in [
        ("Run-Id", stage.run_id.to_string()),
        ("Execution", stage.execution.to_string()),
        ("Firing", stage.firing.to_string()),
        ("Attempt", stage.attempt.to_string()),
    ] {
        message = crate::run_start::checkout::commit_message::append_trailer(&message, key, &value)
            .map_err(MaterializeError::Git)?;
    }
    Ok(message)
}

fn checkpoint_message(stage: crate::api_runs::stage_checkpoints::StageAttempt) -> Result<String, MaterializeError> {
    let body = format!("Stage execution {}, firing {}, attempt {}", stage.execution, stage.firing, stage.attempt);
    checkpoint_message_with_body(stage, Some(&body))
}

fn checkpoint_message_legacy(stage: crate::api_runs::stage_checkpoints::StageAttempt) -> Result<String, MaterializeError> {
    checkpoint_message_with_body(stage, None)
}

fn checkpoint_message_with_body(stage: crate::api_runs::stage_checkpoints::StageAttempt, body: Option<&str>) -> Result<String, MaterializeError> {
    crate::run_start::checkout::commit_message::format(
        "Record stage checkpoint", body, &[
            ("Run-Id", &stage.run_id.to_string()),
            ("Execution", &stage.execution.to_string()),
            ("Firing", &stage.firing.to_string()),
            ("Attempt", &stage.attempt.to_string()),
        ],
    ).map_err(MaterializeError::Git)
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
    commit_with_identity(workspace, limits, message, None).await
}

async fn commit_with_identity(workspace: &Path, limits: &Limits, message: &str, identity: Option<(&str, &str)>) -> Result<(), MaterializeError> {
    let (name, email) = match identity {
        Some(identity) => identity,
        None => ("Scarlett", "workflow@scarlett.invalid"),
    };
    let name = format!("user.name={name}");
    let email = format!("user.email={email}");
    run_workspace_git(
        workspace,
        limits,
        &[
            "-c",
            &name,
            "-c",
            &email,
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
