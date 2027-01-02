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
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_BYTES: u64 = 20 * 1024 * 1024;
const DIRECTORY: OFlags = OFlags::RDONLY.union(OFlags::CLOEXEC).union(OFlags::DIRECTORY);
const CONFINED: ResolveFlags = ResolveFlags::BENEATH.union(ResolveFlags::NO_SYMLINKS).union(ResolveFlags::NO_XDEV);

pub(super) struct RunWorkspace {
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
    pub(super) async fn load(pool: &PgPool, run: Uuid) -> Result<Option<Self>, sqlx::Error> {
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

    pub(super) async fn capture(self, pool: &PgPool, root: &Path, pinned: &File, stage_id: String, key: crate::flow::store::types::StepKey) -> Result<Capture, &'static str> {
        if !crate::api_runs::stage_checkpoints::begin(pool, key).await.map_err(|_| "uncertain")? {
            return Err("uncertain");
        }
        let (parent, sha) = git_materializer::checkpoint_local(root, StageAttempt::from(key))
            .await.map_err(|_| "uncertain")?;
        if !crate::api_runs::stage_checkpoints::finish(pool, key, &parent, &sha, &self.branch).await.map_err(|_| "uncertain")? {
            return Err("uncertain");
        }
        let diff = safe_git::capture(root, &parent, &safe_git::run_api_limits())
            .await.map_err(|_| "workspace_checkpoint_failed")?;
        if diff.head.as_deref() != Some(sha.as_str()) {
            return Err("workspace_checkpoint_failed");
        }
        let (files, artifact_warning) = if self.includes.is_empty() {
            (Vec::new(), false)
        } else {
            let pinned = pinned.try_clone().map_err(|_| "workspace_checkpoint_failed")?;
            tokio::task::spawn_blocking(move || scan(&pinned, &self.includes)).await
                .map_err(|_| "workspace_checkpoint_failed")?
                .map_err(|_| "workspace_checkpoint_failed")?
        };
        Ok(Capture { org: self.org, project: self.project, stage_id, parent, sha,
            branch: self.branch, diff: diff.patch, truncated: diff.patch_cut, artifact_warning, files })
    }
}

type Files = Vec<(String, Vec<u8>)>;

fn scan(root: &File, includes: &GlobSet) -> std::io::Result<(Files, bool)> {
    let mut dirs = vec![(Dir::read_from(root)?, String::new())];
    let mut candidates = Vec::new();
    let mut oversized = false;
    let mut remaining = MAX_ENTRIES;
    while let Some((dir, prefix)) = dirs.last_mut() {
        let Some(entry) = dir.read().transpose()? else { dirs.pop(); continue; };
        remaining = remaining.checked_sub(1).ok_or_else(|| std::io::Error::other("artifact scan limit"))?;
        let Ok(name) = entry.file_name().to_str() else { continue; };
        if matches!(name, "." | ".." | ".git") || name.contains('\\') || name.chars().any(char::is_control) {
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
                if size > MAX_FILE_BYTES { oversized = true; } else { candidates.push((size, path)); }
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
        open_file(root, &path)?.take(MAX_FILE_BYTES.min(budget) + 1).read_to_end(&mut bytes)?;
        let actual = u64::try_from(bytes.len()).map_err(std::io::Error::other)?;
        if actual > MAX_FILE_BYTES || actual > budget { oversized |= actual > MAX_FILE_BYTES; continue; }
        budget -= actual;
        files.push((path, bytes));
    }
    let warning = files.is_empty() && oversized;
    Ok((files, warning))
}

#[cfg(test)]
#[path = "stage_finish_tests.rs"]
mod tests;

fn open_file(root: &File, path: &str) -> std::io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let fd = fs::openat2(root, path, flags, Mode::empty(), CONFINED)?;
    if FileType::from_raw_mode(fs::fstat(&fd)?.st_mode) != FileType::RegularFile {
        return Err(std::io::Error::other("artifact is not a regular file"));
    }
    Ok(File::from(fd))
}
