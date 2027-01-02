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

pub(crate) fn prepare(org: &str, project: &str, revision: &str) -> Result<OutcomeSnapshot, String> {
    let map = std::env::var_os(MAP_ENV).ok_or("repository map is not configured")?;
    let mapping = find_mapping(map.into(), org, project, None)?.ok_or("project has no default repository mapping")?;
    let mirror = mapping.mirror_path.ok_or("project repository has no local mirror")?;
    let tools = mapping.toolchain.ok_or("project repository has no trusted Rust toolchain")?;
    let temp = std::env::var_os("SCARLETT_SANDBOX_TEMP").ok_or("sandbox temporary directory is not configured")?;
    snapshot(&mirror, Path::new(&temp), revision, Toolchain { cargo: tools.cargo, rustc: tools.rustc })
}

pub(crate) fn snapshot(mirror: &Path, temp: &Path, revision: &str, toolchain: Toolchain) -> Result<OutcomeSnapshot, String> {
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
    let parent = Git::new(directory.path(), &worktree)?.snapshot(&["rev-parse", "HEAD^1"], &lock)?;
    validate_revision(&parent)?;
    materialize_local_snapshot(&baseline, mirror, &parent, &lock)?;
    Ok(OutcomeSnapshot { _directory: directory, roots: AllowedRoots { worktree, temp: scratch }, toolchain, parent, baseline })
}
