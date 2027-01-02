use std::fs::File;
use std::io::Read;
use std::path::Path;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use rustix::fs::{self, Dir, FileType, Mode, OFlags, ResolveFlags};
use sqlx::PgPool;
use uuid::Uuid;

use crate::api_runs::{git_materializer, stage_checkpoints::{Capture, StageAttempt}};
use crate::safe_git;

const MAX_ENTRIES: usize = 10_000;
const MAX_FILES: usize = 256;
pub(crate) const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_BYTES: u64 = 20 * 1024 * 1024;
const DIRECTORY: OFlags = OFlags::RDONLY.union(OFlags::CLOEXEC).union(OFlags::DIRECTORY);
const CONFINED: ResolveFlags = ResolveFlags::BENEATH.union(ResolveFlags::NO_SYMLINKS).union(ResolveFlags::NO_XDEV);

pub(in crate::flow::steps) struct RunWorkspace {
    org: String,
    project: String,
    branch: String,
    includes: GlobSet,
}

pub(crate) fn patterns(includes: &[String]) -> Option<GlobSet> {
    if includes.len() > 32 {
        return None;
    }
    let mut builder = GlobSetBuilder::new();
    for glob in includes {
        if glob.is_empty() || glob.len() > 256 || glob.starts_with('/') || glob.chars().any(char::is_control) {
            return None;
        }
        builder.add(GlobBuilder::new(glob).literal_separator(true).build().ok()?);
    }
    builder.build().ok()
}

impl RunWorkspace {
    pub(in crate::flow::steps) async fn load(pool: &PgPool, run: Uuid) -> Result<Option<Self>, sqlx::Error> {
        let row: Option<(String, String, Option<serde_json::Value>)> = sqlx::query_as(
            "SELECT a.org,a.project_id,a.context#>'{args,artifact_include}'
             FROM public.scarlett_api_runs a JOIN flow.run f
               ON f.run_id=a.run_id AND f.project_id=a.project_id WHERE f.run_id=$1",
        ).bind(run).fetch_optional(pool).await?;
        row.map(|(org, project, include)| {
            let includes = match include {
                Some(value) if !value.is_null() => serde_json::from_value::<Vec<String>>(value)
                    .map_err(|_| sqlx::Error::Protocol("invalid artifact selection".into()))?,
                _ => Vec::new(),
            };
            let includes = patterns(&includes).ok_or_else(|| sqlx::Error::Protocol("invalid artifact selection".into()))?;
            Ok(Self { org, project, branch: git_materializer::run_branch(run), includes })
        }).transpose()
    }

    pub(super) async fn capture(self, pool: &PgPool, root: &Path, pinned: &File, stage_id: String, key: crate::flow::store::types::StepKey, claim_no: i64, message: Option<&str>, outcome: &str, environment: &std::collections::BTreeMap<String, String>) -> Result<Capture, &'static str> {
        if !crate::api_runs::stage_checkpoints::begin(pool, key, claim_no, outcome).await.map_err(|_| "uncertain")? {
            return Err("uncertain");
        }
        let (parent, sha) = git_materializer::checkpoint_with_identity(root, StageAttempt::from(key), message, super::git_identity(environment))
            .await.map_err(|_| "workspace_checkpoint_failed")?;
        if !crate::api_runs::stage_checkpoints::finish(pool, key, claim_no, &parent, &sha, &self.branch).await.map_err(|_| "uncertain")? {
            return Err("workspace_checkpoint_failed");
        }
        let base = crate::api_runs::run_changes::get(pool, &self.org, &self.project, key.run_id)
            .await.map_err(|_| "workspace_checkpoint_failed")?
            .and_then(|change| change.base_commit)
            .ok_or("workspace_checkpoint_failed")?;
        let (diff, run_diff) = capture_ranges(root, &parent, &base, &sha).await?;
        let pinned = pinned.try_clone().map_err(|_| "workspace_checkpoint_failed")?;
        let (files, artifact_warning, oversized) = tokio::task::spawn_blocking(move || scan(&pinned, &self.includes)).await
            .map_err(|_| "workspace_checkpoint_failed")?
            .map_err(|_| "workspace_checkpoint_failed")?;
        Ok(Capture { org: self.org, project: self.project, stage_id, parent, sha,
            branch: self.branch, diff: diff.patch, truncated: diff.truncated,
            base, run_diff: run_diff.patch, run_truncated: run_diff.truncated, artifact_warning, files, oversized })
    }
}

async fn capture_ranges(root: &Path, parent: &str, base: &str, sha: &str)
    -> Result<(safe_git::WorkspaceCapture, safe_git::WorkspaceCapture), &'static str> {
    let limits = safe_git::run_api_limits();
    let stage = safe_git::capture(root, parent, &limits).await.map_err(|_| "workspace_checkpoint_failed")?;
    let run = if base == parent { stage.clone() } else {
        safe_git::capture(root, base, &limits).await.map_err(|_| "workspace_checkpoint_failed")?
    };
    if stage.head.as_deref() != Some(sha) || run.head.as_deref() != Some(sha) {
        return Err("workspace_checkpoint_failed");
    }
    Ok((stage, run))
}

pub(crate) type Files = Vec<(String, Vec<u8>)>;

pub(crate) fn scan(root: &File, includes: &GlobSet) -> std::io::Result<(Files, bool, Vec<(String, u64)>)> {
    if includes.is_empty() {
        return Ok((Vec::new(), false, Vec::new()));
    }
    let mut dirs = vec![(Dir::read_from(root)?, String::new())];
    let mut candidates = Vec::new();
    let mut oversized = Vec::new();
    let mut remaining = MAX_ENTRIES;
    while let Some((dir, prefix)) = dirs.last_mut() {
        let Some(entry) = dir.read().transpose()? else { dirs.pop(); continue; };
        remaining = remaining.checked_sub(1).ok_or_else(|| std::io::Error::other("artifact scan limit"))?;
        let Ok(name) = entry.file_name().to_str() else { continue; };
        if matches!(name, "." | ".." | ".git") || name.contains('\\') {
            continue;
        }
        let path = if prefix.is_empty() { name.to_owned() } else { format!("{prefix}/{name}") };
        if path.len() > 1024 { continue; }
        match entry.file_type() {
            FileType::Directory => {
                let fd = fs::openat2(root, path.as_str(), DIRECTORY, Mode::empty(), CONFINED)?;
                dirs.push((Dir::new(fd)?, path));
            }
            FileType::RegularFile if includes.is_match(&path) => {
                let fd = open_file(root, &path)?;
                let size = u64::try_from(fs::fstat(&fd)?.st_size).map_err(std::io::Error::other)?;
                if size > MAX_FILE_BYTES { oversized.push((path, size)); }
                else if !path.chars().any(char::is_control) { candidates.push((size, path)); }
            }
            _ => {}
        }
    }
    candidates.sort_unstable();
    let mut files = Vec::new();
    let mut budget = MAX_BYTES;
    for (size, path) in candidates {
        if files.len() == MAX_FILES || size > budget { break; }
        let mut bytes = Vec::new();
        let file = open_file(root, &path)?;
        let actual_size = u64::try_from(fs::fstat(&file)?.st_size).map_err(std::io::Error::other)?;
        if actual_size > MAX_FILE_BYTES { oversized.push((path, actual_size)); continue; }
        file.take(MAX_FILE_BYTES.min(budget) + 1).read_to_end(&mut bytes)?;
        let actual = u64::try_from(bytes.len()).map_err(std::io::Error::other)?;
        if actual > MAX_FILE_BYTES { oversized.push((path, actual)); continue; }
        if actual > budget { continue; }
        budget -= actual;
        files.push((path, bytes));
    }
    let warning = files.is_empty() && !oversized.is_empty();
    Ok((files, warning, oversized))
}

#[cfg(test)]
#[path = "stage_finish_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "stage_range_tests.rs"]
mod range_tests;

fn open_file(root: &File, path: &str) -> std::io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let fd = fs::openat2(root, path, flags, Mode::empty(), CONFINED)?;
    if FileType::from_raw_mode(fs::fstat(&fd)?.st_mode) != FileType::RegularFile {
        return Err(std::io::Error::other("artifact is not a regular file"));
    }
    Ok(File::from(fd))
}
