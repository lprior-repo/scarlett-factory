mod confined;
mod host_workspace;

pub(crate) use host_workspace::{checkpoint_local, checkpoint_with_identity, find_checkpoint, initialize_empty};

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use sqlx::PgPool;

use super::super::Scope;
use super::resolve::{MirrorSource, trusted_mirror_for_pin};
use super::{MaterializeError, PinnedProvenance, validate_ref, validate_sha};
use confined::{Limits, run_git};

pub(crate) async fn checkout_pinned(
    pool: &PgPool,
    scope: &Scope,
    pin: &PinnedProvenance,
    workspace: &Path,
) -> Result<(), MaterializeError> {
    validate_sha(&pin.base_commit)?;
    validate_ref("run branch", &pin.run_branch)?;
    let trusted = trusted_mirror_for_pin(pool, scope, pin).await?;
    let MirrorSource::Mirror(mirror) = trusted.source()? else {
        return Err(MaterializeError::CloneUrlUnavailable);
    };
    let workspace = validate_workspace(workspace)?;
    let mirror = validate_mirror(mirror, &workspace)?;
    run_sequence(&mirror, &workspace, pin).await
}

fn validate_workspace(path: &Path) -> Result<PathBuf, MaterializeError> {
    let path = validate_private_workspace(path)?;
    if fs::read_dir(&path)
        .map_err(|error| io_error("workspace read", error))?
        .next()
        .transpose()
        .map_err(|error| io_error("workspace entry", error))?
        .is_some()
    {
        return Err(destination("workspace must be an empty private canonical directory"));
    }
    Ok(path)
}

fn validate_private_workspace(path: &Path) -> Result<PathBuf, MaterializeError> {
    if !path.is_absolute() || path.parent().is_none() || path.components().count() > 64 {
        return Err(destination("workspace must be a bounded absolute path"));
    }
    let metadata =
        fs::symlink_metadata(path).map_err(|error| io_error("workspace metadata", error))?;
    if !metadata.is_dir()
        || metadata.permissions().mode() & 0o777 != 0o700
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || fs::canonicalize(path).as_deref().ok() != Some(path)
    {
        return Err(destination("workspace must be a private canonical directory"));
    }
    Ok(path.to_owned())
}

fn validate_mirror(path: &Path, workspace: &Path) -> Result<PathBuf, MaterializeError> {
    if !path.is_absolute() || path.parent().is_none() {
        return Err(destination("trusted mirror must be absolute"));
    }
    let mirror = path
        .canonicalize()
        .map_err(|error| io_error("trusted mirror", error))?;
    if mirror == Path::new("/")
        || mirror.starts_with(workspace)
        || workspace.starts_with(&mirror)
        || !mirror.join("HEAD").is_file()
        || !mirror.join("objects").is_dir()
    {
        return Err(destination(
            "trusted mirror must be a separate bare Git repository",
        ));
    }
    Ok(mirror)
}

async fn run_sequence(
    mirror: &Path,
    workspace: &Path,
    pin: &PinnedProvenance,
) -> Result<(), MaterializeError> {
    let limits = Limits::new()?;
    clone_mirror(mirror, workspace, &limits, &pin.base_commit).await?;
    let base = format!("{}^{{commit}}", pin.base_commit);
    verify_revision(mirror, workspace, &limits, &base, &pin.base_commit).await?;
    let branch = format!("refs/heads/{}", pin.run_branch);
    let zero = "0".repeat(pin.base_commit.len());
    run_git(
        mirror,
        workspace,
        &limits,
        &[
            "-C",
            "/workspace",
            "update-ref",
            &branch,
            &pin.base_commit,
            &zero,
        ],
    )
    .await?;
    run_git(
        mirror,
        workspace,
        &limits,
        &[
            "-C",
            "/workspace",
            "checkout",
            "--quiet",
            "--detach",
            &pin.base_commit,
        ],
    )
    .await?;
    verify_revision(mirror, workspace, &limits, "HEAD", &pin.base_commit).await?;
    verify_revision(mirror, workspace, &limits, &branch, &pin.base_commit).await?;
    Ok(())
}

async fn clone_mirror(
    mirror: &Path,
    workspace: &Path,
    limits: &Limits,
    revision: &str,
) -> Result<(), MaterializeError> {
    run_git(mirror, workspace, limits, &["init", "--quiet", "--template=", "/workspace"]).await?;
    run_git(
        mirror,
        workspace,
        limits,
        &[
            "-C", "/workspace", "-c", "uploadpack.allowAnySHA1InWant=true",
            "fetch", "--quiet", "--depth=1", "--no-tags", "/mirror", revision,
        ],
    )
    .await?;
    Ok(())
}

async fn verify_revision(
    mirror: &Path,
    workspace: &Path,
    limits: &Limits,
    revision: &str,
    expected: &str,
) -> Result<(), MaterializeError> {
    let bytes = run_git(
        mirror,
        workspace,
        limits,
        &["-C", "/workspace", "rev-parse", "--verify", revision],
    )
    .await?;
    let resolved = output_string(bytes)?;
    if resolved.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(MaterializeError::PinMismatch {
            requested: expected.to_owned(),
            resolved: resolved.chars().take(128).collect(),
        })
    }
}

fn output_string(bytes: Vec<u8>) -> Result<String, MaterializeError> {
    let value = String::from_utf8(bytes).map_err(|_| git_error("Git output is not UTF-8"))?;
    let value = value.trim();
    if value.len() > 256 || value.bytes().any(|byte| byte.is_ascii_control()) {
        return Err(git_error("Git returned an invalid revision"));
    }
    Ok(value.to_owned())
}

fn destination(message: &str) -> MaterializeError {
    MaterializeError::Destination(message.to_owned())
}

fn git_error(message: &str) -> MaterializeError {
    MaterializeError::Git(message.to_owned())
}

pub(crate) fn io_error(operation: &'static str, source: impl Into<std::io::Error>) -> MaterializeError {
    MaterializeError::Io { operation, source: source.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_workspace_reports_operation_and_io_cause() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let error = validate_workspace(&directory.path().join("missing")).unwrap_err();
        let source = std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<std::io::Error>())
            .expect("workspace I/O cause");
        assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(error.to_string(), format!("Git operation failed: workspace metadata: {source}"));
    }

    #[tokio::test]
    async fn confined_clone_verifies_the_pinned_commit() {
        if !Path::new("/usr/bin/git").is_file()
            || crate::sandbox::bwrap::ensure_isolated_root().is_err()
        {
            return;
        }
        let root = tempfile::tempdir().expect("temporary directory");
        let seed = root.path().join("seed");
        let mirror = root.path().join("mirror.git");
        let workspace = root.path().join("workspace");
        fs::create_dir(&seed).expect("seed");
        fs::create_dir(&workspace).expect("workspace");
        fs::set_permissions(&workspace, fs::Permissions::from_mode(0o700)).expect("permissions");
        let seed = seed.to_str().expect("seed path");
        let mirror_text = mirror.to_str().expect("mirror path");
        let git = |args: &[&str]| {
            let status = std::process::Command::new("/usr/bin/git")
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .status()
                .expect("git fixture");
            assert!(status.success());
        };
        git(&["init", "-q", seed]);
        git(&["-C", seed, "config", "user.name", "Fixture"]);
        git(&[
            "-C",
            seed,
            "config",
            "user.email",
            "fixture@example.invalid",
        ]);
        fs::write(root.path().join("seed/source.txt"), b"earlier\n").expect("source");
        git(&["-C", seed, "add", "source.txt"]);
        git(&["-C", seed, "commit", "-qm", "earlier"]);
        fs::write(root.path().join("seed/source.txt"), b"pinned\n").expect("source");
        git(&["-C", seed, "add", "source.txt"]);
        git(&["-C", seed, "commit", "-qm", "fixture"]);
        let output = std::process::Command::new("/usr/bin/git")
            .args(["-C", seed, "rev-parse", "HEAD"])
            .output()
            .expect("revision");
        assert!(output.status.success());
        let sha = String::from_utf8(output.stdout).expect("revision UTF-8");
        let sha = sha.trim();
        git(&["clone", "-q", "--bare", seed, mirror_text]);
        let pin = PinnedProvenance {
            repository: "https://example.invalid/repository".to_owned(),
            base_branch: "main".to_owned(),
            base_commit: sha.to_owned(),
            run_branch: "run-fixture".to_owned(),
            workflow_source: None,
        };
        run_sequence(&mirror, &workspace, &pin)
            .await
            .expect("pinned checkout");
        assert_eq!(
            fs::read(workspace.join("source.txt")).expect("checked out source"),
            b"pinned\n"
        );
        assert!(workspace.join(".git/shallow").is_file());
        let history = std::process::Command::new("/usr/bin/git")
            .args(["-C", workspace.to_str().expect("workspace path"), "rev-list", "--count", "HEAD"])
            .output().expect("workspace history");
        assert!(history.status.success());
        assert_eq!(String::from_utf8(history.stdout).expect("history count").trim(), "1");
        fs::write(workspace.join("source.txt"), b"changed\n").expect("change");
        checkpoint_local(&workspace, crate::api_runs::stage_checkpoints::StageAttempt {
            run_id: uuid::Uuid::nil(), execution: 0, firing: 0, attempt: 0,
        }, None).await.expect("checkpoint");
        let output = std::process::Command::new("/usr/bin/git")
            .args(["-C", workspace.to_str().expect("workspace path"), "rev-parse", "HEAD^"])
            .output().expect("checkpoint parent");
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).expect("parent").trim(), sha);
        let unavailable = root.path().join("unavailable");
        fs::create_dir(&unavailable).expect("workspace");
        let missing = PinnedProvenance {
            base_commit: "0000000000000000000000000000000000000001".to_owned(),
            ..pin
        };
        assert!(run_sequence(&mirror, &unavailable, &missing).await.is_err());
        assert!(!unavailable.join("source.txt").exists());
    }

    #[test]
    fn rejects_nonempty_workspace() {
        let root = tempfile::tempdir().expect("temporary directory");
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).expect("workspace");
        fs::set_permissions(&workspace, fs::Permissions::from_mode(0o700)).expect("permissions");
        fs::write(workspace.join("occupied"), b"x").expect("fixture");
        assert!(validate_workspace(&workspace).is_err());
    }
}
