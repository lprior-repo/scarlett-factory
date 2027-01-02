use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const METADATA_LIMIT: usize = 8 * 1024 * 1024;
const SMALL_OUTPUT_LIMIT: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureLimits {
    pub patch_bytes: usize,
    pub file_bytes: u64,
    pub files: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCapture {
    pub head: String,
    pub patch: Vec<u8>,
    pub truncated: bool,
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

pub async fn capture(
    root: &Path,
    base: &str,
    limits: &CaptureLimits,
) -> Result<WorkspaceCapture, CaptureError> {
    let root = canonical_root(root)?;
    let git_dir = repository_git_dir(&root)?;
    let objects = repository_objects(&root, &git_dir)?;
    let head = resolve_head(&git_dir)?;
    let base = resolve_base(base, &head)?;
    let scratch = tempfile::tempdir().map_err(io_failure)?;
    let shadow = scratch.path().join("git");
    let index = scratch.path().join("index");
    create_shadow(&shadow, &objects, &head)?;
    let tree = stage(&root, &shadow, &index, &head).await?;
    let (patch, patch_truncated) =
        diff_patch(&root, &shadow, &index, &base, &tree, limits.patch_bytes).await?;
    let changes_truncated =
        changed_files_exceed(&root, &shadow, &index, &base, &tree, limits, head.len()).await?;
    Ok(WorkspaceCapture {
        head,
        patch,
        truncated: patch_truncated || changes_truncated,
    })
}

async fn stage(
    root: &Path,
    shadow: &Path,
    index: &Path,
    head: &str,
) -> Result<String, CaptureError> {
    let mut command = git_command(root, shadow, index);
    command.args(["rev-parse", "--show-toplevel"]);
    let top = output(command, "rev-parse", SMALL_OUTPUT_LIMIT).await?;
    if trim_line_ending(&top) != root.as_os_str().as_encoded_bytes() {
        return Err(CaptureError::NotRepository);
    }
    let mut command = git_command(root, shadow, index);
    command.args(["add", "-A", "--", "."]);
    output(command, "add", SMALL_OUTPUT_LIMIT).await?;
    let mut command = git_command(root, shadow, index);
    command.arg("write-tree");
    let tree = output(command, "write-tree", SMALL_OUTPUT_LIMIT).await?;
    let tree = String::from_utf8(tree).map_err(|_| git_failure("write-tree is not UTF-8"))?;
    let oid = tree.trim();
    if !valid_oid(oid, head.len()) {
        return Err(git_failure("write-tree returned an invalid object id"));
    }
    Ok(oid.to_owned())
}

async fn diff_patch(
    root: &Path,
    shadow: &Path,
    index: &Path,
    base: &str,
    tree: &str,
    limit: usize,
) -> Result<(Vec<u8>, bool), CaptureError> {
    let mut command = diff_command(root, shadow, index);
    command
        .arg("--patch")
        .arg("--unified=3")
        .arg("--src-prefix=a/")
        .arg("--dst-prefix=b/")
        .arg("--end-of-options")
        .arg(format!("{base}^{{commit}}"))
        .arg(tree)
        .arg("--");
    run(command, "diff", None, limit).await
}

async fn changed_files_exceed(
    root: &Path,
    shadow: &Path,
    index: &Path,
    base: &str,
    tree: &str,
    limits: &CaptureLimits,
    oid_length: usize,
) -> Result<bool, CaptureError> {
    let mut command = diff_command(root, shadow, index);
    command
        .arg("--raw")
        .arg("-z")
        .arg("--end-of-options")
        .arg(format!("{base}^{{commit}}"))
        .arg(tree)
        .arg("--");
    let (raw, truncated) = run(command, "diff", None, METADATA_LIMIT).await?;
    if truncated {
        return Ok(true);
    }
    let (files, blobs) = parse_raw(&raw)?;
    if files > limits.files {
        return Ok(true);
    }
    blob_sizes_exceed(root, shadow, index, &blobs, limits.file_bytes, oid_length).await
}

async fn blob_sizes_exceed(
    root: &Path,
    shadow: &Path,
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
    let mut command = git_command(root, shadow, index);
    command
        .arg("cat-file")
        .arg("--batch-check=%(objectname) %(objecttype) %(objectsize)");
    let (sizes, truncated) = run(command, "cat-file", Some(&input), METADATA_LIMIT).await?;
    if truncated {
        return Ok(true);
    }
    inspect_sizes(&sizes, file_bytes)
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
    Ok(git_dir)
}

fn repository_objects(root: &Path, git_dir: &Path) -> Result<PathBuf, CaptureError> {
    let objects = git_dir.join("objects");
    let metadata = fs::symlink_metadata(&objects).map_err(io_failure)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(CaptureError::NotRepository);
    }
    let objects = fs::canonicalize(&objects).map_err(io_failure)?;
    if !objects.starts_with(root) || objects.parent() != Some(git_dir) {
        return Err(CaptureError::NotRepository);
    }
    for name in ["alternates", "http-alternates"] {
        match fs::symlink_metadata(objects.join("info").join(name)) {
            Ok(_) => {
                return Err(git_failure("workspace object alternates are not allowed"));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_failure(error)),
        }
    }
    Ok(objects)
}

fn create_shadow(shadow: &Path, objects: &Path, head: &str) -> Result<(), CaptureError> {
    fs::create_dir_all(shadow.join("objects/info")).map_err(io_failure)?;
    fs::create_dir_all(shadow.join("info")).map_err(io_failure)?;
    fs::create_dir_all(shadow.join("refs")).map_err(io_failure)?;
    let config = if head.len() == 64 {
        "[core]\n\trepositoryformatversion = 1\n\tbare = false\n[extensions]\n\tobjectformat = sha256\n"
    } else {
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n"
    };
    fs::write(shadow.join("config"), config).map_err(io_failure)?;
    fs::write(shadow.join("HEAD"), format!("{head}\n")).map_err(io_failure)?;
    fs::write(
        shadow.join("info/attributes"),
        "* -filter -text -ident -working-tree-encoding -merge\n",
    )
    .map_err(io_failure)?;
    let mut alternates = objects.as_os_str().as_encoded_bytes().to_vec();
    if alternates.contains(&b'\n') || alternates.contains(&b'\0') {
        return Err(CaptureError::NotRepository);
    }
    alternates.push(b'\n');
    fs::write(shadow.join("objects/info/alternates"), alternates).map_err(io_failure)?;
    Ok(())
}

fn resolve_base(base: &str, head: &str) -> Result<String, CaptureError> {
    if base == "HEAD" || valid_oid(base, head.len()) {
        Ok(base.to_owned())
    } else {
        Err(git_failure("invalid base commit id"))
    }
}

fn resolve_head(git_dir: &Path) -> Result<String, CaptureError> {
    let bytes = read_regular(&git_dir.join("HEAD"), SMALL_OUTPUT_LIMIT).map_err(io_failure)?;
    let head = std::str::from_utf8(&bytes)
        .map_err(|_| git_failure("HEAD is not UTF-8"))?
        .trim();
    if valid_oid(head, head.len()) {
        return Ok(head.to_owned());
    }
    let reference = head
        .strip_prefix("ref: ")
        .ok_or_else(|| git_failure("HEAD does not name a commit"))?;
    resolve_reference(git_dir, reference)
}

fn resolve_reference(git_dir: &Path, reference: &str) -> Result<String, CaptureError> {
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
            return parse_oid(value).ok_or_else(|| git_failure("invalid reference value"));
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
                    return parse_oid(oid).ok_or_else(|| git_failure("invalid packed reference"));
                }
            }
        }
        return Err(git_failure("HEAD reference is missing"));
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

fn git_command(root: &Path, shadow: &Path, index: &Path) -> Command {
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
        .env("GIT_INDEX_FILE", index)
        .arg("--git-dir")
        .arg(shadow)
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

fn diff_command(root: &Path, shadow: &Path, index: &Path) -> Command {
    let mut command = git_command(root, shadow, index);
    command.args([
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--find-renames",
        "--ignore-submodules=all",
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

fn parse_raw(raw: &[u8]) -> Result<(usize, Vec<String>), CaptureError> {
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
        let oid = column(&columns, 3)?;
        let status = column(&columns, 4)?;
        fields
            .next()
            .ok_or_else(|| git_failure("raw diff path is missing"))?;
        if status.starts_with('R') || status.starts_with('C') {
            fields
                .next()
                .ok_or_else(|| git_failure("raw diff rename path is missing"))?;
        }
        files = files
            .checked_add(1)
            .ok_or_else(|| git_failure("too many changed files"))?;
        if !valid_oid(oid, oid.len()) {
            return Err(git_failure("raw diff returned an invalid object id"));
        }
        if oid.bytes().any(|byte| byte != b'0') {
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
            continue;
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
