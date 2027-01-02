use std::fs;
use std::io;
use std::io::Read;
use std::path::Path;

use rustix::fs::{AtFlags, FileType, Mode, OFlags};

use super::git::{
    changed_files_exceed, diff_patch, empty_tree, git_command, object_format, output, resolve_base,
    resolve_commit, run, transfer_objects, verify_commit,
};
use super::refs::{canonical_root, repository_git_dir, resolve_head, valid_oid};
use super::{
    CaptureError, CaptureLimits, METADATA_LIMIT, SMALL_OUTPUT_LIMIT, WorkspaceCapture, git_failure,
    io_failure,
};

const SCRATCH_BUDGET: u64 = 512 * 1024 * 1024;
const MAX_LINK_BYTES: usize = 4096;
const WALK_LIMIT: usize = 128;
const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(crate) async fn head(root: &Path) -> Result<Option<String>, CaptureError> {
    let root = canonical_root(root)?;
    let git_dir = repository_git_dir(&root)?;
    match resolve_head(&git_dir)? {
        Some(head) => {
            verify_commit(&root, &git_dir, &head).await?;
            Ok(Some(head))
        }
        None => Ok(None),
    }
}

pub(crate) async fn capture(
    root: &Path,
    base: &str,
    limits: &CaptureLimits,
) -> Result<WorkspaceCapture, CaptureError> {
    let root = canonical_root(root)?;
    let git_dir = repository_git_dir(&root)?;
    let head = resolve_head(&git_dir)?;
    let format = object_format(&root, &git_dir).await?;
    let oid_length = if format == "sha256" { 64 } else { 40 };
    let scratch = tempfile::tempdir().map_err(io_failure)?;
    let shadow = scratch.path().join("git");
    let index = scratch.path().join("index");
    let snapshot = scratch.path().join("work");
    fs::create_dir(&snapshot).map_err(io_failure)?;
    create_shadow(&shadow, &format)?;
    let (base_endpoint, head_endpoint) = match &head {
        Some(head) => {
            verify_commit(&root, &git_dir, head).await?;
            let head_oid = resolve_commit(&root, &git_dir, head).await?;
            let base = resolve_base(base, oid_length)?;
            let base_oid = resolve_commit(&root, &git_dir, &base).await?;
            transfer_objects(
                &root,
                &git_dir,
                &shadow,
                &index,
                &[base_oid.clone(), head_oid.clone()],
            )
            .await?;
            (base_oid, head_oid)
        }
        None => {
            let tree = empty_tree(&shadow, &index, oid_length).await?;
            (tree.clone(), tree)
        }
    };
    let mut command = git_command(&shadow, &snapshot, &index);
    if head.is_some() {
        command.arg("read-tree").arg(&head_endpoint);
    } else {
        command.arg("read-tree").arg("--empty");
    }
    output(command, "read-tree", SMALL_OUTPUT_LIMIT).await?;
    let manifest = workspace_manifest(&shadow, &root, &index).await?;
    let ignored = ignored_present(&shadow, &root, &index).await?;
    let mut content_unavailable = false;
    stage_snapshot(
        &root,
        &shadow,
        &snapshot,
        &index,
        &manifest,
        limits,
        &mut content_unavailable,
    )
    .await?;
    let mut command = git_command(&shadow, &snapshot, &index);
    command.arg("write-tree");
    let tree = output(command, "write-tree", SMALL_OUTPUT_LIMIT).await?;
    let tree = String::from_utf8(tree).map_err(|_| git_failure("write-tree is not UTF-8"))?;
    let tree = tree.trim();
    if !valid_oid(tree, oid_length) {
        return Err(git_failure("write-tree returned an invalid object id"));
    }
    let (patch, patch_cut) = diff_patch(
        &shadow,
        &snapshot,
        &index,
        &base_endpoint,
        tree,
        limits.patch_bytes,
    )
    .await?;
    if changed_files_exceed(
        &shadow,
        &snapshot,
        &index,
        &base_endpoint,
        tree,
        limits,
        oid_length,
    )
    .await?
    {
        content_unavailable = true;
    }
    Ok(WorkspaceCapture {
        head,
        patch,
        truncated: patch_cut || content_unavailable,
        patch_cut,
        content_unavailable,
        ignored_content_present: ignored,
    })
}

async fn workspace_manifest(
    shadow: &Path,
    root: &Path,
    index: &Path,
) -> Result<Vec<String>, CaptureError> {
    let mut command = git_command(shadow, root, index);
    command.args([
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ]);
    let (raw, truncated) = run(command, "ls-files", None, METADATA_LIMIT).await?;
    if truncated {
        return Err(git_failure("ls-files output exceeded its limit"));
    }
    let mut paths = Vec::new();
    for entry in raw.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        let path =
            std::str::from_utf8(entry).map_err(|_| git_failure("ls-files path is not UTF-8"))?;
        if !safe_relative(path) {
            return Err(git_failure("ls-files returned an unsafe path"));
        }
        paths.push(path.to_owned());
    }
    Ok(paths)
}

async fn ignored_present(shadow: &Path, root: &Path, index: &Path) -> Result<bool, CaptureError> {
    let mut command = git_command(shadow, root, index);
    command.args([
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
    ]);
    let (raw, truncated) = run(command, "ls-files", None, METADATA_LIMIT).await?;
    Ok(truncated || raw.iter().any(|byte| *byte != 0))
}

fn safe_relative(path: &str) -> bool {
    let path = path.strip_suffix('/').unwrap_or(path);
    if path.is_empty() || path.starts_with('/') {
        return false;
    }
    !path
        .split('/')
        .any(|part| part.is_empty() || matches!(part, "." | ".."))
}

struct Staged {
    source: rustix::fd::OwnedFd,
    destination: rustix::fd::OwnedFd,
    index_input: Vec<u8>,
}

enum Entry {
    Present,
    Missing,
    Unavailable,
}

async fn stage_snapshot(
    root: &Path,
    shadow: &Path,
    snapshot: &Path,
    index: &Path,
    manifest: &[String],
    limits: &CaptureLimits,
    content_unavailable: &mut bool,
) -> Result<(), CaptureError> {
    let source = rustix::fs::open(root, DIRECTORY_FLAGS, Mode::empty())
        .map_err(|error| io_failure(error.into()))?;
    let destination =
        rustix::fs::open(snapshot, DIRECTORY_FLAGS, Mode::empty())
            .map_err(|error| io_failure(error.into()))?;
    let mut staged = Staged {
        source,
        destination,
        index_input: Vec::new(),
    };
    let budget = u64::try_from(limits.files)
        .ok()
        .and_then(|files| files.checked_mul(limits.file_bytes))
        .unwrap_or(u64::MAX)
        .min(SCRATCH_BUDGET);
    let mut remaining = budget;
    if manifest.len() > limits.files {
        *content_unavailable = true;
    }
    for path in manifest.iter().take(limits.files) {
        match stage_entry(&mut staged, path.as_str(), limits.file_bytes, &mut remaining) {
            Ok(Entry::Present | Entry::Missing) => {
                staged.index_input.extend_from_slice(path.as_bytes());
                staged.index_input.push(0);
            }
            Ok(Entry::Unavailable) => *content_unavailable = true,
            Err(error) => return Err(error),
        }
    }
    if !staged.index_input.is_empty() {
        let mut command = git_command(shadow, snapshot, index);
        command
            .arg("update-index")
            .arg("--add")
            .arg("--remove")
            .arg("-z")
            .arg("--stdin");
        let (bytes, truncated) = run(
            command,
            "update-index",
            Some(&staged.index_input),
            SMALL_OUTPUT_LIMIT,
        )
        .await?;
        if truncated {
            return Err(git_failure("update-index output exceeded its limit"));
        }
        if !bytes.is_empty() {
            return Err(git_failure("update-index reported an error"));
        }
    }
    Ok(())
}

fn stage_entry(
    staged: &mut Staged,
    path: &str,
    file_bytes: u64,
    remaining: &mut u64,
) -> Result<Entry, CaptureError> {
    let directory_entry = path.ends_with('/');
    let path = path.strip_suffix('/').unwrap_or(path);
    let components = path.split('/').collect::<Vec<_>>();
    let (name, parents) = match components.split_last() {
        Some((name, parents)) => (*name, parents),
        None => return Ok(Entry::Unavailable),
    };
    let source = match open_parents(&staged.source, parents, false) {
        Ok(directory) => directory,
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound) => {
            return Ok(Entry::Missing);
        }
        Err(_) => return Ok(Entry::Unavailable),
    };
    let metadata = match rustix::fs::statat(&source, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(metadata) => metadata,
        Err(rustix::io::Errno::NOENT) | Err(rustix::io::Errno::NOTDIR) => {
            return Ok(Entry::Missing);
        }
        Err(_) => return Ok(Entry::Unavailable),
    };
    let file_type = FileType::from_raw_mode(metadata.st_mode);
    if directory_entry || file_type == FileType::Directory {
        return Ok(Entry::Unavailable);
    }
    let destination = match open_parents(&staged.destination, parents, true) {
        Ok(directory) => directory,
        Err(_) => return Ok(Entry::Unavailable),
    };
    if file_type == FileType::Symlink {
        let target = match rustix::fs::readlinkat(&source, name, Vec::new()) {
            Ok(target) if target.as_bytes().len() <= MAX_LINK_BYTES => target,
            _ => return Ok(Entry::Unavailable),
        };
        let _ = rustix::fs::unlinkat(&destination, name, AtFlags::empty());
        if rustix::fs::symlinkat(target.as_c_str(), &destination, name).is_err() {
            return Ok(Entry::Unavailable);
        }
        return Ok(Entry::Present);
    }
    if file_type != FileType::RegularFile {
        return Ok(Entry::Unavailable);
    }
    let size = u64::try_from(metadata.st_size).unwrap_or(u64::MAX);
    if size > file_bytes || size > *remaining {
        return Ok(Entry::Unavailable);
    }
    let file = match rustix::fs::openat(&source, name, FILE_FLAGS, Mode::empty()) {
        Ok(file) => file,
        Err(rustix::io::Errno::NOENT) => return Ok(Entry::Missing),
        Err(_) => return Ok(Entry::Unavailable),
    };
    let actual = match rustix::fs::fstat(&file) {
        Ok(metadata) => metadata,
        Err(_) => return Ok(Entry::Unavailable),
    };
    if FileType::from_raw_mode(actual.st_mode) != FileType::RegularFile
        || u64::try_from(actual.st_size).ok() != Some(size)
    {
        return Ok(Entry::Unavailable);
    }
    let mode = if actual.st_mode & 0o111 != 0 {
        0o755
    } else {
        0o644
    };
    let _ = rustix::fs::unlinkat(&destination, name, AtFlags::empty());
    let output_flags = OFlags::WRONLY
        .union(OFlags::CREATE)
        .union(OFlags::EXCL)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);
    let output = match rustix::fs::openat(
        &destination,
        name,
        output_flags,
        Mode::from_bits_retain(mode),
    ) {
        Ok(output) => output,
        Err(_) => return Ok(Entry::Unavailable),
    };
    if !copy_file(file, output, size) {
        let _ = rustix::fs::unlinkat(&destination, name, AtFlags::empty());
        return Ok(Entry::Unavailable);
    }
    *remaining = remaining.saturating_sub(size);
    Ok(Entry::Present)
}

fn open_parents(
    root: &rustix::fd::OwnedFd,
    parents: &[&str],
    create: bool,
) -> io::Result<rustix::fd::OwnedFd> {
    if parents.len() > WALK_LIMIT {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "path too deep"));
    }
    let mut directory = rustix::io::dup(root)?;
    for &parent in parents {
        if parent == ".git" {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "repository metadata",
            ));
        }
        let next = match rustix::fs::openat(&directory, parent, DIRECTORY_FLAGS, Mode::empty()) {
            Ok(next) => next,
            Err(rustix::io::Errno::NOENT) if create => {
                rustix::fs::mkdirat(&directory, parent, Mode::from_bits_retain(0o755))?;
                rustix::fs::openat(&directory, parent, DIRECTORY_FLAGS, Mode::empty())?
            }
            Err(error) => return Err(error.into()),
        };
        if rustix::fs::statat(&next, ".git", AtFlags::SYMLINK_NOFOLLOW).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "nested repository",
            ));
        }
        directory = next;
    }
    Ok(directory)
}

fn copy_file(input: rustix::fd::OwnedFd, output: rustix::fd::OwnedFd, size: u64) -> bool {
    let mut reader = fs::File::from(input);
    let mut writer = fs::File::from(output);
    let mut limited = reader.by_ref().take(size.saturating_add(1));
    match io::copy(&mut limited, &mut writer) {
        Ok(written) => written == size,
        Err(_) => false,
    }
}
fn create_shadow(shadow: &Path, format: &str) -> Result<(), CaptureError> {
    fs::create_dir_all(shadow.join("objects/info")).map_err(io_failure)?;
    fs::create_dir_all(shadow.join("objects/pack")).map_err(io_failure)?;
    fs::create_dir_all(shadow.join("info")).map_err(io_failure)?;
    fs::create_dir_all(shadow.join("refs/heads")).map_err(io_failure)?;
    let config = match format {
        "sha256" => {
            "[core]\n\trepositoryformatversion = 1\n\tbare = false\n\texcludesFile = /dev/null\n[extensions]\n\tobjectformat = sha256\n"
        }
        _ => "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\texcludesFile = /dev/null\n",
    };
    fs::write(shadow.join("config"), config).map_err(io_failure)?;
    fs::write(shadow.join("info/exclude"), "").map_err(io_failure)?;
    fs::write(
        shadow.join("info/attributes"),
        "* -filter -text -ident -working-tree-encoding -merge -diff\n",
    )
    .map_err(io_failure)?;
    fs::write(shadow.join("HEAD"), "ref: refs/heads/capture\n").map_err(io_failure)
}

#[cfg(test)]
mod tests;
