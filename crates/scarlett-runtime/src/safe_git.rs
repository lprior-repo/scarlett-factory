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
const PACK_LIMIT: usize = 64 * 1024 * 1024;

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
    let scratch = tempfile::tempdir().map_err(io_failure)?;
    let shadow = scratch.path().join("git");
    let index = scratch.path().join("index");
    create_shadow(&shadow)?;
    let Some(head) = head else {
        return Ok(WorkspaceCapture {
            head: None,
            patch: Vec::new(),
            truncated: false,
        });
    };
    let base = resolve_base(base, &head)?;
    let (base_oid, head_oid) = resolve_commits(&root, &git_dir, &base, &head).await?;
    transfer_objects(&root, &git_dir, &shadow, &[base_oid, head_oid]).await?;
    create_reference(&shadow, &head_oid)?;
    let tree = stage(&root, &shadow, &index, &head_oid).await?;
    let (patch, patch_truncated) =
        diff_patch(&root, &shadow, &index, &base_oid, &tree, limits.patch_bytes).await?;
    let changes_truncated = changed_files_exceed(
        &root,
        &shadow,
        &index,
        &base_oid,
        &tree,
        limits,
        head_oid.len(),
    )
    .await?;
    Ok(WorkspaceCapture {
        head: Some(head_oid),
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
    command.args(["read-tree", head]);
    output(command, "read-tree", SMALL_OUTPUT_LIMIT).await?;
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
    Ok(git_dir)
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

async fn resolve_commits(
    root: &Path,
    git_dir: &Path,
    base: &str,
    head: &str,
) -> Result<(String, String), CaptureError> {
    let mut command = agent_command(root, git_dir);
    command.args([
        "rev-parse",
        "--verify",
        &format!("{base}^{{commit}}"),
        "--verify",
        &format!("{head}^{{commit}}"),
    ]);
    let bytes = output(command, "rev-parse", SMALL_OUTPUT_LIMIT).await?;
    let mut lines = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty());
    let base = lines
        .next()
        .ok_or_else(|| git_failure("base commit is missing"))?;
    let head = lines
        .next()
        .ok_or_else(|| git_failure("head commit is missing"))?;
    if lines.next().is_some() {
        return Err(git_failure("unexpected rev-parse output"));
    }
    let base = std::str::from_utf8(base).map_err(|_| git_failure("base commit is not UTF-8"))?;
    let head = std::str::from_utf8(head).map_err(|_| git_failure("head commit is not UTF-8"))?;
    if !valid_oid(base, base.len()) || !valid_oid(head, head.len()) || base.len() != head.len() {
        return Err(git_failure("invalid resolved commit id"));
    }
    Ok((base.to_owned(), head.to_owned()))
}

async fn transfer_objects(
    root: &Path,
    git_dir: &Path,
    shadow: &Path,
    commits: &[String],
) -> Result<(), CaptureError> {
    let mut input = Vec::new();
    for commit in commits {
        input.extend_from_slice(commit.as_bytes());
        input.push(b'\n');
    }
    let mut pack = agent_command(root, git_dir);
    pack.args([
        "pack-objects",
        "--stdout",
        "--revs",
        "--no-reuse-delta",
        "--no-reuse-object",
        "--thin",
    ]);
    let (pack_bytes, truncated) = run(pack, "pack-objects", Some(&input), PACK_LIMIT).await?;
    if truncated {
        return Err(git_failure("object transfer exceeded its limit"));
    }
    let mut unpack = git_command(root, shadow, &shadow.join("index"));
    unpack.args(["index-pack", "--stdin", "--fix-thin", "--strict"]);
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

fn create_shadow(shadow: &Path) -> Result<(), CaptureError> {
    fs::create_dir_all(shadow.join("objects/info")).map_err(io_failure)?;
    fs::create_dir_all(shadow.join("objects/pack")).map_err(io_failure)?;
    fs::create_dir_all(shadow.join("info")).map_err(io_failure)?;
    fs::create_dir_all(shadow.join("refs/heads")).map_err(io_failure)?;
    fs::write(
        shadow.join("config"),
        "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\texcludesFile = /dev/null\n",
    )
    .map_err(io_failure)?;
    fs::write(shadow.join("info/exclude"), "").map_err(io_failure)?;
    fs::write(
        shadow.join("info/attributes"),
        "* -filter -text -ident -working-tree-encoding -merge -diff\n",
    )
    .map_err(io_failure)?;
    fs::write(shadow.join("HEAD"), "ref: refs/heads/capture\n").map_err(io_failure)
}

fn create_reference(shadow: &Path, head: &str) -> Result<(), CaptureError> {
    fs::write(shadow.join("refs/heads/capture"), format!("{head}\n")).map_err(io_failure)
}

fn resolve_base(base: &str, head: &str) -> Result<String, CaptureError> {
    if base == "HEAD" || valid_oid(base, head.len()) {
        Ok(base.to_owned())
    } else {
        Err(git_failure("invalid base commit id"))
    }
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

fn git_command(root: &Path, shadow: &Path, index: &Path) -> Command {
    let mut command = agent_command(root, shadow);
    command.env("GIT_INDEX_FILE", index);
    command
}

fn diff_command(root: &Path, shadow: &Path, index: &Path) -> Command {
    let mut command = git_command(root, shadow, index);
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
    async fn unborn_head_returns_none() {
        let root = tempfile::tempdir().unwrap();
        git(root.path(), &["init", "-q"]);
        fs::write(root.path().join("new.txt"), "new\n").unwrap();
        assert_eq!(head(root.path()).await.unwrap(), None);
        let result = capture(root.path(), "HEAD", &limits()).await.unwrap();
        assert_eq!(result.head, None);
        assert!(result.patch.is_empty());
        assert!(!result.truncated);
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
        assert!(!result.truncated);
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
