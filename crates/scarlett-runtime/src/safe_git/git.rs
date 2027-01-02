use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

use super::refs::valid_oid;
use super::{
    CaptureError, CaptureLimits, METADATA_LIMIT, SMALL_OUTPUT_LIMIT, git_failure, io_failure,
};

const GIT_TIMEOUT: Duration = Duration::from_secs(30);
const PACK_LIMIT: usize = 64 * 1024 * 1024;

pub(super) async fn object_format(root: &Path, git_dir: &Path) -> Result<String, CaptureError> {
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

pub(super) async fn empty_tree(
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

pub(super) async fn verify_commit(
    root: &Path,
    git_dir: &Path,
    oid: &str,
) -> Result<(), CaptureError> {
    if !valid_oid(oid, oid.len()) {
        return Err(git_failure("invalid commit id"));
    }
    let mut command = agent_command(root, git_dir);
    command.args(["cat-file", "-e", &format!("{oid}^{{commit}}")]);
    output(command, "cat-file", SMALL_OUTPUT_LIMIT).await?;
    Ok(())
}

pub(super) async fn resolve_commit(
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

pub(super) fn resolve_base(base: &str, oid_length: usize) -> Result<String, CaptureError> {
    if base == "HEAD" || valid_oid(base, oid_length) {
        Ok(base.to_owned())
    } else {
        Err(git_failure("invalid base commit id"))
    }
}
pub(super) async fn commit_objects(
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

pub(super) async fn transfer_objects(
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

pub(super) async fn diff_patch(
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

pub(super) async fn changed_files_exceed(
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

pub(super) async fn blob_sizes_exceed(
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

pub(super) fn parse_raw(
    raw: &[u8],
    oid_length: usize,
) -> Result<(usize, Vec<String>), CaptureError> {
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

pub(super) fn column<'a>(columns: &[&'a str], index: usize) -> Result<&'a str, CaptureError> {
    match columns.get(index) {
        Some(column) => Ok(*column),
        None => Err(git_failure("raw diff record is incomplete")),
    }
}

pub(super) fn inspect_sizes(output: &[u8], file_bytes: u64) -> Result<bool, CaptureError> {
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

pub(super) fn trim_line_ending(mut bytes: &[u8]) -> &[u8] {
    while let Some(rest) = bytes
        .strip_suffix(b"\n")
        .or_else(|| bytes.strip_suffix(b"\r"))
    {
        bytes = rest;
    }
    bytes
}
pub(super) fn agent_command(root: &Path, git_dir: &Path) -> Command {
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

pub(super) fn git_command(git_dir: &Path, work_tree: &Path, index: &Path) -> Command {
    let mut command = agent_command(work_tree, git_dir);
    command.env("GIT_INDEX_FILE", index);
    command
}

pub(super) fn diff_command(git_dir: &Path, work_tree: &Path, index: &Path) -> Command {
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

pub(super) async fn output(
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

pub(super) async fn run(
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

pub(super) async fn collect(
    child: &mut Child,
    label: &'static str,
    input: Option<&[u8]>,
    limit: usize,
) -> Result<(Vec<u8>, bool), CaptureError> {
    let read_limit =
        u64::try_from(limit.saturating_add(1)).map_err(|_| git_failure("invalid output limit"))?;
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(git_failure("git stdout is unavailable"));
        }
    };
    let mut reader = stdout.take(read_limit);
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
