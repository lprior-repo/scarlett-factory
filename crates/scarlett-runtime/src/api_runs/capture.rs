use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::{Error, PgPool};
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;
use uuid::Uuid;

use super::blobs::{BlobError, BlobStore, RunScope};
use super::run_changes::{self, BaseCapture, ChangeState, FinalCapture};

const MAX_DIFF_BYTES: usize = 24 * 1024 * 1024;
const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const DIFF_ARGUMENTS: &[&str] = &[
    "diff",
    "--raw",
    "--numstat",
    "-z",
    "--no-abbrev",
    "--find-renames=50%",
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=dirty",
    "--submodule=short",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "-O/dev/null",
    "--no-color",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum GitFailure {
    Started,
    TimedOut,
    Output,
    Status,
    Sha,
    NotWorkspace,
}

impl GitFailure {
    fn detail(self) -> &'static str {
        match self {
            Self::Started => "Git could not be started.",
            Self::TimedOut => "Git capture timed out.",
            Self::Output => "Git capture output was unreadable or too large.",
            Self::Status => "Git capture command failed.",
            Self::Sha => "Git returned an invalid commit id.",
            Self::NotWorkspace => "The workspace is not a repository of its own.",
        }
    }
}

fn storage_error(error: BlobError) -> Error {
    match error {
        BlobError::Database(error) => error,
        BlobError::InvalidEntry
        | BlobError::RunDeleted
        | BlobError::RunNotFound
        | BlobError::NotOwned => Error::Protocol("artifact blob storage rejected capture".into()),
    }
}

fn command(workspace: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(workspace)
        .env(
            "GIT_CEILING_DIRECTORIES",
            workspace.parent().unwrap_or(workspace),
        )
        .arg("-c")
        .arg("core.hooksPath=/dev/null")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

async fn output(workspace: &Path, arguments: &[&str], limit: usize) -> Result<Vec<u8>, GitFailure> {
    let mut command = command(workspace);
    command.args(arguments);
    let mut child = command.spawn().map_err(|_| GitFailure::Started)?;
    let stdout = child.stdout.take().ok_or(GitFailure::Output)?;
    let captured = tokio::time::timeout(GIT_TIMEOUT, async {
        let mut bytes = Vec::with_capacity(limit.min(4096));
        stdout
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| GitFailure::Output)?;
        if bytes.len() > limit {
            child.kill().await.map_err(|_| GitFailure::Output)?;
            return Err(GitFailure::Output);
        }
        let status = child.wait().await.map_err(|_| GitFailure::Status)?;
        if !status.success() {
            return Err(GitFailure::Status);
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| GitFailure::TimedOut)?;
    captured
}

async fn workspace_root(workspace: &Path) -> Result<PathBuf, GitFailure> {
    let root = tokio::fs::canonicalize(workspace)
        .await
        .map_err(|_| GitFailure::NotWorkspace)?;
    let bytes = output(&root, &["rev-parse", "--show-toplevel"], 4096).await?;
    let top = PathBuf::from(
        String::from_utf8(bytes)
            .map_err(|_| GitFailure::Output)?
            .trim(),
    );
    let top = tokio::fs::canonicalize(&top)
        .await
        .map_err(|_| GitFailure::NotWorkspace)?;
    if top != root {
        return Err(GitFailure::NotWorkspace);
    }
    Ok(root)
}

async fn capture_diff(workspace: &Path, base: &str) -> Result<(String, Vec<u8>), GitFailure> {
    let sha = head(workspace).await?;
    let patch = diff(workspace, base).await?;
    Ok((sha, patch))
}

async fn head(workspace: &Path) -> Result<String, GitFailure> {
    let bytes = output(workspace, &["rev-parse", "--verify", "HEAD^{commit}"], 128).await?;
    let sha = std::str::from_utf8(&bytes)
        .map_err(|_| GitFailure::Sha)?
        .trim();
    if sha.len() < 4 || sha.len() > 128 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(GitFailure::Sha);
    }
    Ok(sha.to_owned())
}

async fn diff(workspace: &Path, base: &str) -> Result<Vec<u8>, GitFailure> {
    let base = format!("{base}^{{commit}}");
    let mut arguments = DIFF_ARGUMENTS.to_vec();
    arguments.extend(["--patch", "--end-of-options", &base, "--"]);
    output(workspace, &arguments, MAX_DIFF_BYTES).await
}

fn patch_output(output: &[u8]) -> Result<&[u8], GitFailure> {
    if output.is_empty() {
        return Ok(output);
    }
    let separator = output
        .windows(2)
        .position(|pair| pair == b"\0\0")
        .ok_or(GitFailure::Output)?;
    let patch = &output[separator + 2..];
    if !patch.starts_with(b"diff --git ") {
        return Err(GitFailure::Output);
    }
    Ok(patch)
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
    let capture = match workspace_root(workspace).await {
        Err(failure) => BaseCapture::Unavailable(failure.detail().to_owned()),
        Ok(root) => match head(&root).await {
            Ok(sha) => BaseCapture::Captured(sha),
            Err(failure) => BaseCapture::Unavailable(failure.detail().to_owned()),
        },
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
    let capture = match workspace_root(workspace).await {
        Err(failure) => FinalCapture::Unavailable(failure.detail().to_owned()),
        Ok(root) => match capture_diff(&root, &base).await {
            Err(failure) => FinalCapture::Unavailable(failure.detail().to_owned()),
            Ok((sha, patch)) => match patch_output(&patch) {
                Err(failure) => FinalCapture::Unavailable(failure.detail().to_owned()),
                Ok(patch) => {
                    let hash = BlobStore::new(pool.clone())
                        .write(RunScope::new(&org, &project, run_id), patch)
                        .await
                        .map_err(storage_error)?;
                    FinalCapture::Captured {
                        sha,
                        diff: hash,
                        concluded_at,
                    }
                }
            },
        },
    };
    run_changes::record_final(pool, run_id, &capture).await?;
    Ok(true)
}
