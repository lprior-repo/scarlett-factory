use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const METADATA_LIMIT: usize = 8 * 1024 * 1024;
const SMALL_OUTPUT_LIMIT: usize = 4096;
const PACK_LIMIT: usize = 64 * 1024 * 1024;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureLimits {
    pub patch_bytes: usize,
    pub file_bytes: u64,
    pub files: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCapture {
    pub head: Option<String>,
    pub patch: Vec<u8>,
    pub truncated: bool,
    pub patch_cut: bool,
    pub content_unavailable: bool,
    pub ignored_content_present: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("Workspace directory is missing")]
    Gone,
    #[error("Workspace is not the toplevel of its git repository")]
    NotRepository,
    #[error("Git capture failed: {0}")]
    Git(String),
}

pub fn fabro_limits() -> CaptureLimits {
    CaptureLimits {
        patch_bytes: 8 * 1024 * 1024,
        file_bytes: 3 * 1024 * 1024,
        files: 10_000,
    }
}

pub async fn head(root: &Path) -> Result<Option<String>, CaptureError> {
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

pub async fn capture(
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
    let source = rustix::fs::open(root, DIRECTORY_FLAGS, Mode::empty()).map_err(io_failure)?;
    let destination =
        rustix::fs::open(snapshot, DIRECTORY_FLAGS, Mode::empty()).map_err(io_failure)?;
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
        match stage_entry(&mut staged, path, limits.file_bytes, &mut remaining) {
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

fn canonical_root(root: &Path) -> Result<PathBuf, CaptureError> {
    match fs::metadata(root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(CaptureError::NotRepository),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(CaptureError::Gone),
        Err(error) => return Err(io_failure(error)),
    }
    match fs::canonicalize(root) {
        Ok(root) => Ok(root),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(CaptureError::Gone),
        Err(error) => Err(io_failure(error)),
    }
}

fn repository_git_dir(root: &Path) -> Result<PathBuf, CaptureError> {
    let dotgit = root.join(".git");
    let metadata = fs::symlink_metadata(&dotgit).map_err(|_| CaptureError::NotRepository)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(CaptureError::NotRepository);
    }
    let git_dir = fs::canonicalize(&dotgit).map_err(|_| CaptureError::NotRepository)?;
    if git_dir.parent() != Some(root.as_path()) {
        return Err(CaptureError::NotRepository);
    }
    for name in [
        "commondir",
        "gitdir",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        match fs::symlink_metadata(git_dir.join(name)) {
            Ok(_) => return Err(CaptureError::NotRepository),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_failure(error)),
        }
    }
    for name in ["objects", "objects/info", "objects/pack"] {
        match fs::symlink_metadata(git_dir.join(name)) {
            Ok(metadata) => {
                if !metadata.is_dir() || metadata.file_type().is_symlink() {
                    return Err(CaptureError::NotRepository);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_failure(error)),
        }
    }
    Ok(git_dir)
}

async fn object_format(root: &Path, git_dir: &Path) -> Result<String, CaptureError> {
    let mut command = agent_command(root, git_dir);
    command.args(["rev-parse", "--show-object-format"]);
    let bytes = output(command, "rev-parse", SMALL_OUTPUT_LIMIT).await?;
    let format = std::str::from_utf8(&bytes)
        .map_err(|_| git_failure("object format is not UTF-8"))?
        .trim()
        .to_owned();
    if !matches!(format.as_str(), "sha1" | "sha256") {
        return Err(git_failure("unsupported object format"));
    }
    Ok(format)
}

async fn empty_tree(
    shadow: &Path,
    index: &Path,
    oid_length: usize,
) -> Result<String, CaptureError> {
    let mut command = git_command(shadow, shadow, index);
    command.arg("mktree");
    let bytes = output(command, "mktree", SMALL_OUTPUT_LIMIT).await?;
    let tree = String::from_utf8(bytes).map_err(|_| git_failure("mktree is not UTF-8"))?;
    let tree = tree.trim().to_owned();
    if !valid_oid(&tree, oid_length) {
        return Err(git_failure("mktree returned an invalid object id"));
    }
    Ok(tree)
}

async fn verify_commit(root: &Path, git_dir: &Path, oid: &str) -> Result<(), CaptureError> {
    if !valid_oid(oid, oid.len()) {
        return Err(git_failure("invalid commit id"));
    }
    let mut command = agent_command(root, git_dir);
    command.args(["cat-file", "-e", &format!("{oid}^{{commit}}")]);
    output(command, "cat-file", SMALL_OUTPUT_LIMIT).await?;
    Ok(())
}

async fn resolve_commit(
    root: &Path,
    git_dir: &Path,
    revision: &str,
) -> Result<String, CaptureError> {
    if revision.is_empty() || revision.len() > SMALL_OUTPUT_LIMIT {
        return Err(git_failure("invalid revision"));
    }
    let mut command = agent_command(root, git_dir);
    command
        .arg("rev-parse")
        .arg("--verify")
        .arg("--end-of-options")
        .arg(format!("{revision}^{{commit}}"));
    let bytes = output(command, "rev-parse", SMALL_OUTPUT_LIMIT).await?;
    let oid = trim_line_ending(&bytes);
    let oid = std::str::from_utf8(oid).map_err(|_| git_failure("revision is not UTF-8"))?;
    if !valid_oid(oid, oid.len()) {
        return Err(git_failure("invalid resolved commit id"));
    }
    Ok(oid.to_owned())
}

fn resolve_base(base: &str, oid_length: usize) -> Result<String, CaptureError> {
    if base == "HEAD" || valid_oid(base, oid_length) {
        Ok(base.to_owned())
    } else {
        Err(git_failure("invalid base commit id"))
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

fn resolve_head(git_dir: &Path) -> Result<Option<String>, CaptureError> {
    let bytes = read_regular(&git_dir.join("HEAD"), SMALL_OUTPUT_LIMIT).map_err(io_failure)?;
    let head = std::str::from_utf8(&bytes)
        .map_err(|_| git_failure("HEAD is not UTF-8"))?
        .trim();
    if valid_oid(head, head.len()) {
        return Ok(Some(head.to_owned()));
    }
    let reference = head
        .strip_prefix("ref: ")
        .ok_or_else(|| git_failure("HEAD does not name a commit"))?;
    resolve_reference(git_dir, reference)
}

fn resolve_reference(git_dir: &Path, reference: &str) -> Result<Option<String>, CaptureError> {
    let mut reference = reference.to_owned();
    for _ in 0..8 {
        validate_reference(&reference)?;
        let loose = git_dir.join(&reference);
        if let Some(bytes) = read_optional(&loose, SMALL_OUTPUT_LIMIT).map_err(io_failure)? {
            let value = std::str::from_utf8(&bytes)
                .map_err(|_| git_failure("reference is not UTF-8"))?
                .trim();
            if let Some(next) = value.strip_prefix("ref: ") {
                reference = next.to_owned();
                continue;
            }
            return parse_oid(value)
                .map(Some)
                .ok_or_else(|| git_failure("invalid reference value"));
        }
        if let Some(bytes) =
            read_optional(&git_dir.join("packed-refs"), METADATA_LIMIT).map_err(io_failure)?
        {
            let packed =
                std::str::from_utf8(&bytes).map_err(|_| git_failure("packed-refs is not UTF-8"))?;
            for line in packed.lines() {
                if line.starts_with('#') || line.starts_with('^') {
                    continue;
                }
                let Some((oid, name)) = line.split_once(' ') else {
                    continue;
                };
                if name == reference {
                    return parse_oid(oid)
                        .map(Some)
                        .ok_or_else(|| git_failure("invalid packed reference"));
                }
            }
        }
        return Ok(None);
    }
    Err(git_failure("HEAD reference chain is too long"))
}

fn validate_reference(reference: &str) -> Result<(), CaptureError> {
    if reference.len() > SMALL_OUTPUT_LIMIT
        || !reference.starts_with("refs/")
        || reference.contains(['\0', '\\', ' ', '~', '^', ':', '?', '*', '['])
        || reference.contains("..")
        || reference.contains("@{")
        || reference
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | "..") || part.ends_with('.'))
    {
        return Err(git_failure("unsafe HEAD reference"));
    }
    Ok(())
}

fn parse_oid(value: &str) -> Option<String> {
    if valid_oid(value, value.len()) {
        Some(value.to_owned())
    } else {
        None
    }
}

fn valid_oid(value: &str, length: usize) -> bool {
    value.len() == length
        && matches!(length, 40 | 64)
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn read_optional(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    match read_regular(path, limit) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_regular(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    let within_limit = match u64::try_from(limit) {
        Ok(limit) => metadata.len() <= limit,
        Err(_) => false,
    };
    if !metadata.file_type().is_file() || !within_limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid git metadata file",
        ));
    }
    fs::read(path)
}

async fn commit_objects(
    root: &Path,
    git_dir: &Path,
    commit: &str,
) -> Result<BTreeSet<String>, CaptureError> {
    let mut objects = BTreeSet::new();
    objects.insert(commit.to_owned());
    let mut command = agent_command(root, git_dir);
    command.args([
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{commit}^{{tree}}"),
    ]);
    let bytes = output(command, "rev-parse", SMALL_OUTPUT_LIMIT).await?;
    let tree = String::from_utf8(bytes).map_err(|_| git_failure("tree id is not UTF-8"))?;
    let tree = tree.trim();
    if !valid_oid(tree, tree.len()) {
        return Err(git_failure("invalid tree id"));
    }
    objects.insert(tree.to_owned());
    let mut command = agent_command(root, git_dir);
    command.args(["ls-tree", "-r", "-t", "-z", "--full-tree", commit]);
    let (raw, truncated) = run(command, "ls-tree", None, METADATA_LIMIT).await?;
    if truncated {
        return Err(git_failure("ls-tree output exceeded its limit"));
    }
    for entry in raw.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        let entry =
            std::str::from_utf8(entry).map_err(|_| git_failure("ls-tree entry is not UTF-8"))?;
        let (metadata, _) = entry
            .split_once('\t')
            .ok_or_else(|| git_failure("ls-tree entry is malformed"))?;
        let mut columns = metadata.split(' ');
        let _mode = columns.next();
        let kind = columns
            .next()
            .ok_or_else(|| git_failure("ls-tree type is missing"))?;
        let oid = columns
            .next()
            .ok_or_else(|| git_failure("ls-tree object id is missing"))?;
        if !matches!(kind, "blob" | "tree" | "commit")
            || columns.next().is_some()
            || !valid_oid(oid, oid.len())
        {
            return Err(git_failure("ls-tree returned an invalid entry"));
        }
        if kind != "commit" {
            objects.insert(oid.to_owned());
        }
    }
    Ok(objects)
}

async fn transfer_objects(
    root: &Path,
    git_dir: &Path,
    shadow: &Path,
    index: &Path,
    commits: &[String],
) -> Result<(), CaptureError> {
    let mut objects = BTreeSet::new();
    for commit in commits {
        objects.extend(commit_objects(root, git_dir, commit).await?);
    }
    let mut input = Vec::new();
    for object in &objects {
        input.extend_from_slice(object.as_bytes());
        input.push(b'\n');
    }
    let mut pack = agent_command(root, git_dir);
    pack.args([
        "pack-objects",
        "--stdout",
        "--no-reuse-delta",
        "--no-reuse-object",
    ]);
    let (pack_bytes, truncated) = run(pack, "pack-objects", Some(&input), PACK_LIMIT).await?;
    if truncated {
        return Err(git_failure("object transfer exceeded its limit"));
    }
    let mut unpack = git_command(shadow, shadow, index);
    unpack.args(["index-pack", "--stdin", "--strict"]);
    let (name, truncated) =
        run(unpack, "index-pack", Some(&pack_bytes), SMALL_OUTPUT_LIMIT).await?;
    if truncated {
        return Err(git_failure("index-pack output exceeded its limit"));
    }
    let name = trim_line_ending(&name);
    let name = std::str::from_utf8(name).map_err(|_| git_failure("pack name is not UTF-8"))?;
    let name = name.strip_prefix("pack\t").unwrap_or(name);
    if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(git_failure("index-pack returned an invalid pack name"));
    }
    Ok(())
}

async fn diff_patch(
    shadow: &Path,
    snapshot: &Path,
    index: &Path,
    base: &str,
    tree: &str,
    limit: usize,
) -> Result<(Vec<u8>, bool), CaptureError> {
    let mut command = diff_command(shadow, snapshot, index);
    command
        .arg("--patch")
        .arg("--unified=3")
        .arg("--src-prefix=a/")
        .arg("--dst-prefix=b/")
        .arg("--end-of-options")
        .arg(base)
        .arg(tree)
        .arg("--");
    run(command, "diff", None, limit).await
}

async fn changed_files_exceed(
    shadow: &Path,
    snapshot: &Path,
    index: &Path,
    base: &str,
    tree: &str,
    limits: &CaptureLimits,
    oid_length: usize,
) -> Result<bool, CaptureError> {
    let mut command = diff_command(shadow, snapshot, index);
    command
        .arg("--raw")
        .arg("-z")
        .arg("--no-abbrev")
        .arg("--end-of-options")
        .arg(base)
        .arg(tree)
        .arg("--");
    let (raw, truncated) = run(command, "diff", None, METADATA_LIMIT).await?;
    if truncated {
        return Ok(true);
    }
    let (files, blobs) = parse_raw(&raw, oid_length)?;
    if files > limits.files {
        return Ok(true);
    }
    blob_sizes_exceed(
        shadow,
        snapshot,
        index,
        &blobs,
        limits.file_bytes,
        oid_length,
    )
    .await
}

async fn blob_sizes_exceed(
    shadow: &Path,
    snapshot: &Path,
    index: &Path,
    blobs: &[String],
    file_bytes: u64,
    oid_length: usize,
) -> Result<bool, CaptureError> {
    if blobs.is_empty() {
        return Ok(false);
    }
    let capacity = blobs.len().saturating_mul(oid_length.saturating_add(1));
    let mut input = Vec::with_capacity(capacity);
    for blob in blobs {
        input.extend_from_slice(blob.as_bytes());
        input.push(b'\n');
    }
    let mut command = git_command(shadow, snapshot, index);
    command
        .arg("cat-file")
        .arg("--batch-check=%(objectname) %(objecttype) %(objectsize)");
    let (sizes, truncated) = run(command, "cat-file", Some(&input), METADATA_LIMIT).await?;
    if truncated {
        return Ok(true);
    }
    inspect_sizes(&sizes, file_bytes)
}

fn parse_raw(raw: &[u8], oid_length: usize) -> Result<(usize, Vec<String>), CaptureError> {
    let mut fields = raw.split(|byte| *byte == 0);
    let mut files = 0usize;
    let mut blobs = Vec::new();
    while let Some(metadata) = fields.next() {
        if metadata.is_empty() {
            continue;
        }
        let metadata =
            std::str::from_utf8(metadata).map_err(|_| git_failure("raw diff is not UTF-8"))?;
        let columns = metadata.split(' ').collect::<Vec<_>>();
        if !columns
            .first()
            .is_some_and(|column| column.starts_with(':'))
        {
            return Err(git_failure("invalid raw diff record"));
        }
        let mode = column(&columns, 1)?;
        let oid = column(&columns, 3)?;
        let status = column(&columns, 4)?;
        let renamed = status.starts_with('R') || status.starts_with('C');
        fields
            .next()
            .ok_or_else(|| git_failure("raw diff path is missing"))?;
        if renamed {
            fields
                .next()
                .ok_or_else(|| git_failure("raw diff rename path is missing"))?;
        }
        files = files
            .checked_add(1)
            .ok_or_else(|| git_failure("too many changed files"))?;
        if !valid_oid(oid, oid_length) {
            return Err(git_failure("raw diff returned an invalid object id"));
        }
        if mode != "160000" && oid.bytes().any(|byte| byte != b'0') {
            blobs.push(oid.to_owned());
        }
    }
    Ok((files, blobs))
}

fn column<'a>(columns: &[&'a str], index: usize) -> Result<&'a str, CaptureError> {
    match columns.get(index) {
        Some(column) => Ok(*column),
        None => Err(git_failure("raw diff record is incomplete")),
    }
}

fn inspect_sizes(output: &[u8], file_bytes: u64) -> Result<bool, CaptureError> {
    let mut truncated = false;
    for line in output.split(|byte| *byte == b'\n') {
        if line.is_empty() {
            continue;
        }
        let line =
            std::str::from_utf8(line).map_err(|_| git_failure("cat-file output is not UTF-8"))?;
        if line.ends_with(" missing") {
            return Err(git_failure("captured object is missing"));
        }
        let mut fields = line.rsplitn(3, ' ');
        let size = fields
            .next()
            .ok_or_else(|| git_failure("cat-file size is missing"))?;
        let kind = fields
            .next()
            .ok_or_else(|| git_failure("cat-file type is missing"))?;
        fields
            .next()
            .ok_or_else(|| git_failure("cat-file object id is missing"))?;
        if kind == "blob" {
            let size = size
                .parse::<u64>()
                .map_err(|_| git_failure("invalid cat-file size"))?;
            if size > file_bytes {
                truncated = true;
            }
        }
    }
    Ok(truncated)
}

fn trim_line_ending(mut bytes: &[u8]) -> &[u8] {
    while let Some(rest) = bytes
        .strip_suffix(b"\n")
        .or_else(|| bytes.strip_suffix(b"\r"))
    {
        bytes = rest;
    }
    bytes
}

fn io_failure(error: io::Error) -> CaptureError {
    CaptureError::Git(error.to_string())
}

fn git_failure(message: impl Into<String>) -> CaptureError {
    CaptureError::Git(message.into())
}

fn agent_command(root: &Path, git_dir: &Path) -> Command {
    let mut command = Command::new("/usr/bin/git");
    command
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/nonexistent")
        .env("XDG_CONFIG_HOME", "/nonexistent")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CEILING_DIRECTORIES", root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .arg("--git-dir")
        .arg(git_dir)
        .arg("--work-tree")
        .arg(root)
        .args([
            "--no-pager",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "core.excludesFile=/dev/null",
            "-c",
            "core.quotePath=false",
            "-c",
            "diff.external=",
            "-c",
            "credential.helper=",
            "-c",
            "submodule.recurse=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
        ]);
    command
}

fn git_command(git_dir: &Path, work_tree: &Path, index: &Path) -> Command {
    let mut command = agent_command(work_tree, git_dir);
    command.env("GIT_INDEX_FILE", index);
    command
}

fn diff_command(git_dir: &Path, work_tree: &Path, index: &Path) -> Command {
    let mut command = git_command(git_dir, work_tree, index);
    command.args([
        "diff",
        "--text",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--find-renames",
        "--ignore-submodules=none",
    ]);
    command
}

async fn output(
    command: Command,
    label: &'static str,
    limit: usize,
) -> Result<Vec<u8>, CaptureError> {
    let (bytes, truncated) = run(command, label, None, limit).await?;
    if truncated {
        Err(git_failure(format!("{label} output exceeded its limit")))
    } else {
        Ok(bytes)
    }
}

async fn run(
    mut command: Command,
    label: &'static str,
    input: Option<&[u8]>,
    limit: usize,
) -> Result<(Vec<u8>, bool), CaptureError> {
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(io_failure)?;
    match tokio::time::timeout(GIT_TIMEOUT, collect(&mut child, label, input, limit)).await {
        Ok(result) => result,
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            Err(git_failure(format!("{label} timed out")))
        }
    }
}

async fn collect(
    child: &mut Child,
    label: &'static str,
    input: Option<&[u8]>,
    limit: usize,
) -> Result<(Vec<u8>, bool), CaptureError> {
    let read_limit =
        u64::try_from(limit.saturating_add(1)).map_err(|_| git_failure("invalid output limit"))?;
    let mut reader = child
        .stdout
        .take()
        .ok_or_else(|| git_failure("git stdout is unavailable"))?
        .take(read_limit);
    let mut bytes = Vec::with_capacity(limit.min(4096));
    let stdin = child.stdin.take();
    let write = async move {
        if let (Some(mut writer), Some(input)) = (stdin, input) {
            writer.write_all(input).await?;
            writer.shutdown().await?;
        }
        Ok::<(), io::Error>(())
    };
    let read = reader.read_to_end(&mut bytes);
    let (written, read) = tokio::join!(write, read);
    written.map_err(io_failure)?;
    read.map_err(io_failure)?;
    if bytes.len() > limit {
        bytes.truncate(limit);
        child.start_kill().map_err(io_failure)?;
        child.wait().await.map_err(io_failure)?;
        return Ok((bytes, true));
    }
    let status = child.wait().await.map_err(io_failure)?;
    if !status.success() {
        return Err(git_failure(format!("{label} exited with {status}")));
    }
    Ok((bytes, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;

    fn git(root: &Path, args: &[&str]) {
        let status = StdCommand::new("/usr/bin/git")
            .arg("-C")
            .arg(root)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn repository() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "-q"]);
        fs::write(root.path().join("tracked.txt"), "base\n").unwrap();
        git(root.path(), &["add", "."]);
        git(root.path(), &["commit", "-qm", "base"]);
        root
    }

    fn limits() -> CaptureLimits {
        CaptureLimits {
            patch_bytes: 1024 * 1024,
            file_bytes: 1024 * 1024,
            files: 1000,
        }
    }

    #[tokio::test]
    async fn unborn_head_diffs_against_empty_tree() {
        let root = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "-q"]);
        fs::write(root.path().join("new.txt"), "new\n").unwrap();
        git(root.path(), &["add", "."]);
        assert_eq!(head(root.path()).await.unwrap(), None);
        let result = capture(root.path(), "HEAD", &limits()).await.unwrap();
        assert_eq!(result.head, None);
        let patch = String::from_utf8_lossy(&result.patch);
        assert!(patch.contains("new.txt"), "{patch}");
        assert!(patch.contains("+new"), "{patch}");
        assert!(!result.truncated);
        assert!(!result.patch_cut);
        assert!(!result.content_unavailable);
    }

    #[tokio::test]
    async fn ignored_untracked_files_stay_excluded() {
        let root = repository();
        let base = head(root.path()).await.unwrap().unwrap();
        fs::write(root.path().join(".gitignore"), "secret\n").unwrap();
        fs::write(root.path().join("secret"), "do not capture\n").unwrap();
        fs::write(root.path().join("visible.txt"), "visible\n").unwrap();
        let result = capture(root.path(), &base, &limits()).await.unwrap();
        let patch = String::from_utf8_lossy(&result.patch);
        assert!(patch.contains("visible.txt"), "{patch}");
        assert!(!patch.contains("secret"), "{patch}");
        assert!(result.ignored_content_present);
        assert!(!result.truncated);
        assert!(!result.content_unavailable);
    }

    #[tokio::test]
    async fn patch_cut_is_reported_separately() {
        let root = repository();
        let base = head(root.path()).await.unwrap().unwrap();
        fs::write(root.path().join("tracked.txt"), "changed\n").unwrap();
        let tight = CaptureLimits {
            patch_bytes: 16,
            ..limits()
        };
        let result = capture(root.path(), &base, &tight).await.unwrap();
        assert!(result.patch_cut);
        assert!(result.truncated);
        assert!(!result.content_unavailable);
        assert!(result.patch.len() <= 16);
        let roomy = capture(root.path(), &base, &limits()).await.unwrap();
        assert!(!roomy.patch_cut);
        assert!(!roomy.truncated);
    }

    #[tokio::test]
    async fn oversized_file_marks_content_unavailable() {
        let root = repository();
        let base = head(root.path()).await.unwrap().unwrap();
        fs::write(root.path().join("big.txt"), vec![b'x'; 64 * 1024]).unwrap();
        let tight = CaptureLimits {
            file_bytes: 1024,
            ..limits()
        };
        let result = capture(root.path(), &base, &tight).await.unwrap();
        assert!(result.content_unavailable);
        assert!(result.truncated);
        assert!(!result.patch_cut);
        let patch = String::from_utf8_lossy(&result.patch);
        assert!(!patch.contains("big.txt"), "{patch}");
    }

    #[tokio::test]
    async fn file_count_limit_marks_content_unavailable() {
        let root = repository();
        let base = head(root.path()).await.unwrap().unwrap();
        for index in 0..4 {
            fs::write(root.path().join(format!("file{index}.txt")), "data\n").unwrap();
        }
        let tight = CaptureLimits {
            files: 1,
            ..limits()
        };
        let result = capture(root.path(), &base, &tight).await.unwrap();
        assert!(result.content_unavailable);
        assert!(result.truncated);
    }

    #[tokio::test]
    async fn tree_diff_attribute_does_not_hide_text_hunks() {
        let root = repository();
        let base = head(root.path()).await.unwrap().unwrap();
        fs::write(root.path().join(".gitattributes"), "* -diff\n").unwrap();
        fs::write(root.path().join("tracked.txt"), "changed\n").unwrap();
        let result = capture(root.path(), &base, &limits()).await.unwrap();
        let patch = String::from_utf8_lossy(&result.patch);
        assert!(patch.contains("+changed"), "{patch}");
        assert!(patch.contains("-base"), "{patch}");
    }

    #[tokio::test]
    async fn deletions_are_captured() {
        let root = repository();
        let base = head(root.path()).await.unwrap().unwrap();
        fs::remove_file(root.path().join("tracked.txt")).unwrap();
        let result = capture(root.path(), &base, &limits()).await.unwrap();
        let patch = String::from_utf8_lossy(&result.patch);
        assert!(patch.contains("tracked.txt"), "{patch}");
        assert!(patch.contains("-base"), "{patch}");
        assert!(!result.truncated);
    }

    #[tokio::test]
    async fn alternates_are_rejected() {
        let root = repository();
        let outside = tempfile::tempdir().unwrap();
        git(outside.path(), &["init", "-q", "--bare"]);
        let alternates = root.path().join(".git/objects/info/alternates");
        fs::create_dir_all(alternates.parent().unwrap()).unwrap();
        fs::write(
            &alternates,
            outside.path().join("objects").to_str().unwrap(),
        )
        .unwrap();
        assert!(head(root.path()).await.is_err());
    }

    #[tokio::test]
    async fn commondir_is_rejected() {
        let root = repository();
        fs::write(root.path().join(".git/commondir"), "../other").unwrap();
        assert!(head(root.path()).await.is_err());
    }

    #[tokio::test]
    async fn nested_repository_is_not_silently_omitted() {
        let root = repository();
        let base = head(root.path()).await.unwrap().unwrap();
        let nested = root.path().join("nested");
        fs::create_dir(&nested).unwrap();
        git(&nested, &["init", "-q"]);
        fs::write(nested.join("inner.txt"), "inner\n").unwrap();
        let result = capture(root.path(), &base, &limits()).await;
        match result {
            Ok(capture) => {
                let patch = String::from_utf8_lossy(&capture.patch);
                assert!(
                    capture.truncated || patch.contains("nested"),
                    "nested repo omitted without truncation: {patch}"
                );
            }
            Err(_) => {}
        }
    }
}
