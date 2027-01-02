use super::{Git, MAP_ENV, find_mapping, materialize_local_snapshot, validate_revision};
use crate::sandbox::{AllowedRoots, Toolchain};
use std::{fs, path::{Path, PathBuf}};

pub(crate) struct OutcomeSnapshot {
    _directory: tempfile::TempDir,
    pub(crate) roots: AllowedRoots,
    pub(crate) toolchain: Toolchain,
    pub(crate) parent: String,
    pub(crate) baseline: PathBuf,
}

pub(crate) fn prepare(org: &str, project: &str, source_id: Option<&str>, repository: Option<&str>, revision: &str, baseline: Option<&str>) -> Result<OutcomeSnapshot, String> {
    let map = std::env::var_os(MAP_ENV).ok_or("repository map is not configured")?;
    let mapping = if source_id.is_some() || repository.is_none() {
        find_mapping(map.into(), org, project, source_id)?
    } else {
        let bytes = fs::File::open(map).map_err(|e| e.to_string())?;
        use std::io::Read;
        let mut bounded = Vec::new();
        bytes.take(1_048_577).read_to_end(&mut bounded).map_err(|e| e.to_string())?;
        if bounded.len() > 1_048_576 { return Err("repository map exceeds 1 MiB".into()); }
        let rows: Vec<super::Mapping> = serde_json::from_slice(&bounded).map_err(|e| e.to_string())?;
        let mut matching = rows.into_iter().filter(|row| {
            row.org_id == org && row.factory_project_id == project && row.remote_url.as_deref()
                .is_some_and(|url| repository.is_some_and(|name| url == name ||
                    crate::run_api::pull_requests::github_repository_coordinates(url)
                        .is_some_and(|(owner, repo)| name.eq_ignore_ascii_case(&format!("{owner}/{repo}")))))
        });
        let mapping = matching.next();
        if matching.next().is_some() { return Err("outcome repository mapping is ambiguous".into()); }
        mapping
    }.ok_or("outcome repository has no trusted project mapping")?;
    let mirror = mapping.mirror_path.ok_or("project repository has no local mirror")?;
    let tools = mapping.toolchain.ok_or("project repository has no trusted Rust toolchain")?;
    let temp = std::env::var_os("SCARLETT_SANDBOX_TEMP").ok_or("sandbox temporary directory is not configured")?;
    snapshot(&mirror, Path::new(&temp), revision, baseline, Toolchain { cargo: tools.cargo, rustc: tools.rustc })
}

pub(crate) fn snapshot(mirror: &Path, temp: &Path, revision: &str, parent: Option<&str>, toolchain: Toolchain) -> Result<OutcomeSnapshot, String> {
    validate_revision(revision)?;
    let io = |error: std::io::Error| error.to_string();
    let temp = temp.canonicalize().map_err(io)?;
    let directory = tempfile::tempdir_in(&temp).map_err(io)?;
    let worktree = directory.path().join("merged");
    let baseline = directory.path().join("before");
    let scratch = directory.path().join("scratch");
    for path in [&worktree, &baseline, &scratch] { fs::create_dir(path).map_err(io)?; }
    let lock = fs::File::create(directory.path().join("checkout.lock")).map_err(io)?;
    materialize_local_snapshot(&worktree, mirror, revision, &lock)?;
    let actual_parent = Git::new(directory.path(), &worktree)?.snapshot(&["rev-parse", "HEAD^1"], &lock)?;
    if parent.is_some_and(|expected| actual_parent != expected) {
        return Err("delivered revision does not match its recorded first parent".into());
    }
    let parent = actual_parent;
    materialize_local_snapshot(&baseline, mirror, &parent, &lock)?;
    Ok(OutcomeSnapshot { _directory: directory, roots: AllowedRoots { worktree, temp: scratch }, toolchain, parent, baseline })
}
