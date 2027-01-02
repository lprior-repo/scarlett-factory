use std::collections::{HashMap, HashSet};

use jiff::Timestamp;

use super::files::ChangeKind;
use super::git::{GitCommand, GitError, GitOutput, GitWorkspace};
use super::patch::{PatchEntry, is_sensitive, split_sections};
use super::ports::ArtifactError;
use crate::units::factory_workspace_fs::parse_numstat;

const LISTING_LIMIT: usize = 8 * 1024 * 1024;
const PATCH_LIMIT: usize = 16 * 1024 * 1024;
const BLOB_HEADER_LIMIT: usize = 128;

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

pub(super) fn failed(operation: &str, reason: &str) -> ArtifactError {
    ArtifactError::unavailable(format!("Sandbox {operation} failed: {reason}"))
}

pub(super) async fn run(
    workspace: &dyn GitWorkspace,
    operation: &str,
    command: GitCommand,
) -> Result<GitOutput, ArtifactError> {
    workspace.git(command).await.map_err(|error| {
        match &error {
            GitError::TimedOut => tracing::warn!(operation, "Run git command timed out"),
            GitError::Io(source) => {
                tracing::error!(operation, kind = ?source.kind(), "Run git command failed");
            }
        }
        failed(operation, &error.to_string())
    })
}

pub(super) struct Commit {
    pub sha: String,
    pub committed_at: Option<Timestamp>,
}

pub(super) async fn resolve(
    workspace: &dyn GitWorkspace,
    reference: &str,
) -> Result<Commit, ArtifactError> {
    let commit = format!("{reference}^{{commit}}");
    let output = run(
        workspace,
        "git show",
        GitCommand::new(
            &[
                "show",
                "-s",
                "--no-show-signature",
                "--format=%H %cI",
                "--end-of-options",
                &commit,
                "--",
            ],
            1024,
        ),
    )
    .await?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut fields = text.trim().split(' ');
    let sha = fields.next().unwrap_or_default();
    if !output.success || !is_object_id(sha) {
        return Err(ArtifactError::unavailable(
            "Failed to resolve sandbox git ref.",
        ));
    }
    Ok(Commit {
        sha: sha.to_owned(),
        committed_at: fields.next().and_then(|date| date.parse().ok()),
    })
}

pub(super) fn is_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[derive(Debug)]
pub(super) struct Change {
    old_mode: String,
    new_mode: String,
    old_blob: String,
    new_blob: String,
    status: u8,
    old_path: String,
    new_path: String,
}

impl Change {
    pub(super) fn sensitive(&self) -> bool {
        is_sensitive(&self.old_path) || is_sensitive(&self.new_path)
    }

    pub(super) fn path(&self) -> &str {
        &self.new_path
    }

    pub(super) fn kind(&self) -> ChangeKind {
        let mode = |mode: &str| self.old_mode == mode || self.new_mode == mode;
        if mode("120000") {
            ChangeKind::Symlink
        } else if mode("160000") {
            ChangeKind::Submodule
        } else {
            match self.status {
                b'A' => ChangeKind::Added,
                b'D' => ChangeKind::Deleted,
                b'R' => ChangeKind::Renamed,
                _ => ChangeKind::Modified,
            }
        }
    }

    pub(super) fn names(&self) -> (String, String) {
        let side = |absent: bool, path: &str| {
            if absent {
                String::new()
            } else {
                path.to_owned()
            }
        };
        (
            side(self.status == b'A', &self.old_path),
            side(self.status == b'D', &self.new_path),
        )
    }

    pub(super) fn blobs(&self) -> (Option<&str>, Option<&str>) {
        (present(&self.old_blob), present(&self.new_blob))
    }

    fn patch_sections(&self) -> usize {
        match self.status {
            b'U' => 0,
            b'T' => 2,
            _ => 1,
        }
    }
}

fn present(blob: &str) -> Option<&str> {
    (!blob.bytes().all(|byte| byte == b'0')).then_some(blob)
}

pub(super) type Numstat = HashMap<String, (Option<u64>, Option<u64>, bool)>;

pub(super) struct Listing {
    pub changes: Vec<Change>,
    pub numstat: Numstat,
    patch: String,
    truncated: bool,
}

pub(super) enum DiffFailure {
    Refused,
    Unavailable(ArtifactError),
}

impl From<ArtifactError> for DiffFailure {
    fn from(error: ArtifactError) -> Self {
        Self::Unavailable(error)
    }
}

pub(super) async fn committed(
    workspace: &dyn GitWorkspace,
    from: &str,
    to: &str,
) -> Result<Listing, DiffFailure> {
    let (from, to) = (format!("{from}^{{commit}}"), format!("{to}^{{commit}}"));
    let mut arguments = DIFF_ARGUMENTS.to_vec();
    arguments.extend(["--end-of-options", &from, &to, "--"]);
    listing(workspace, GitCommand::new(&arguments, LISTING_LIMIT), false).await
}

pub(super) async fn working_tree(
    workspace: &dyn GitWorkspace,
    base: &str,
) -> Result<Listing, DiffFailure> {
    let base = format!("{base}^{{commit}}");
    let mut arguments = DIFF_ARGUMENTS.to_vec();
    arguments.extend(["--patch", "--end-of-options", &base, "--"]);
    let limit = LISTING_LIMIT + PATCH_LIMIT;
    listing(workspace, GitCommand::new(&arguments, limit), true).await
}

async fn listing(
    workspace: &dyn GitWorkspace,
    command: GitCommand,
    with_patch: bool,
) -> Result<Listing, DiffFailure> {
    let output = run(workspace, "git diff", command).await?;
    if !output.success {
        return Err(DiffFailure::Refused);
    }
    let unreadable = || failed("git diff", "output could not be read");
    let (changes, rest) = parse_raw(&output.stdout).ok_or_else(unreadable)?;
    let separator = rest.windows(2).position(|pair| pair == b"\0\0");
    let (numstat, patch) = match separator {
        Some(index) if with_patch => (&rest[..=index], &rest[index + 2..]),
        _ if output.stdout_truncated => {
            return Err(failed("git diff", "too many changed files").into());
        }
        _ => (rest, b"".as_slice()),
    };
    Ok(Listing {
        changes,
        numstat: parse_numstat(numstat),
        patch: String::from_utf8_lossy(patch).into_owned(),
        truncated: output.stdout_truncated,
    })
}

fn parse_raw(output: &[u8]) -> Option<(Vec<Change>, &[u8])> {
    let mut changes = Vec::<Change>::new();
    let mut rest = output;
    while rest.first() == Some(&b':') {
        let header = std::str::from_utf8(field(&mut rest)?).ok()?;
        let mut parts = header.strip_prefix(':')?.split(' ');
        let (old_mode, new_mode) = (parts.next()?, parts.next()?);
        let (old_blob, new_blob) = (parts.next()?, parts.next()?);
        let status = *parts.next()?.as_bytes().first()?;
        let old_path = String::from_utf8_lossy(field(&mut rest)?).into_owned();
        let new_path = if matches!(status, b'R' | b'C') {
            String::from_utf8_lossy(field(&mut rest)?).into_owned()
        } else {
            old_path.clone()
        };
        changes.push(Change {
            old_mode: old_mode.to_owned(),
            new_mode: new_mode.to_owned(),
            old_blob: old_blob.to_owned(),
            new_blob: new_blob.to_owned(),
            status,
            old_path,
            new_path,
        });
    }
    let listed = changes
        .iter()
        .filter(|change| change.status != b'U')
        .map(|change| change.new_path.clone())
        .collect::<HashSet<_>>();
    changes.retain(|change| change.status != b'U' || !listed.contains(&change.new_path));
    Some((changes, rest))
}

fn field<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let end = rest.iter().position(|byte| *byte == 0)?;
    let (field, tail) = rest.split_at(end);
    *rest = &tail[1..];
    Some(field)
}

impl Listing {
    pub(super) fn patch_entries(&self) -> Result<Vec<PatchEntry<'_>>, ArtifactError> {
        let mut sections = split_sections(&self.patch);
        if self.truncated {
            sections.pop();
        }
        let expected = self.changes.iter().map(Change::patch_sections).sum();
        if sections.len() > expected || (!self.truncated && sections.len() < expected) {
            return Err(failed("git diff", "patch does not match the changed files"));
        }
        let mut sections = sections.into_iter();
        Ok(self
            .changes
            .iter()
            .map(|change| {
                let mut text = None;
                for _ in 0..change.patch_sections() {
                    text = sections.next();
                }
                let (old_name, new_name) = change.names();
                let (additions, deletions, binary) = self
                    .numstat
                    .get(change.path())
                    .copied()
                    .unwrap_or_default();
                PatchEntry {
                    old_name,
                    new_name,
                    kind: change.kind(),
                    binary: binary || text.is_some_and(has_binary_marker),
                    additions: additions.unwrap_or_default(),
                    deletions: deletions.unwrap_or_default(),
                    text,
                }
            })
            .collect())
    }
}

fn has_binary_marker(section: &str) -> bool {
    section
        .lines()
        .any(|line| line.starts_with("Binary files ") && line.ends_with(" differ"))
}

pub(super) async fn blob_sizes(
    workspace: &dyn GitWorkspace,
    blobs: &[&str],
) -> Result<HashMap<String, u64>, ArtifactError> {
    if blobs.is_empty() {
        return Ok(HashMap::new());
    }
    let output = cat_file(
        workspace,
        "--batch-check",
        blobs,
        blobs.len().saturating_mul(BLOB_HEADER_LIMIT),
    )
    .await?;
    Ok(String::from_utf8_lossy(&output)
        .lines()
        .filter_map(|line| {
            let (blob, size) = line.split_once(" blob ")?;
            Some((blob.to_owned(), size.parse().ok()?))
        })
        .collect())
}

pub(super) async fn blob_contents(
    workspace: &dyn GitWorkspace,
    blobs: &[&str],
    total: u64,
) -> Result<HashMap<String, Vec<u8>>, ArtifactError> {
    if blobs.is_empty() {
        return Ok(HashMap::new());
    }
    let limit = usize::try_from(total)
        .unwrap_or(usize::MAX)
        .saturating_add(blobs.len().saturating_mul(BLOB_HEADER_LIMIT));
    let output = cat_file(workspace, "--batch", blobs, limit).await?;
    parse_batch(&output).ok_or_else(|| failed("git cat-file", "output could not be read"))
}

fn parse_batch(output: &[u8]) -> Option<HashMap<String, Vec<u8>>> {
    let mut contents = HashMap::new();
    let mut rest = output;
    while !rest.is_empty() {
        let end = rest.iter().position(|byte| *byte == b'\n')?;
        let header = std::str::from_utf8(&rest[..end]).ok()?;
        rest = &rest[end + 1..];
        let Some((blob, size)) = header.split_once(" blob ") else {
            if header.ends_with(" missing") {
                continue;
            }
            return None;
        };
        let size = size.parse::<usize>().ok()?;
        contents.insert(blob.to_owned(), rest.get(..size)?.to_vec());
        rest = rest.get(size..)?.strip_prefix(b"\n")?;
    }
    Some(contents)
}

async fn cat_file(
    workspace: &dyn GitWorkspace,
    mode: &str,
    blobs: &[&str],
    limit: usize,
) -> Result<Vec<u8>, ArtifactError> {
    let mut input = blobs.join("\n").into_bytes();
    input.push(b'\n');
    let output = run(
        workspace,
        "git cat-file",
        GitCommand::new(&["cat-file", mode], limit).stdin(input),
    )
    .await?;
    if !output.success || output.stdout_truncated {
        return Err(failed("git cat-file", "output could not be read"));
    }
    Ok(output.stdout)
}
