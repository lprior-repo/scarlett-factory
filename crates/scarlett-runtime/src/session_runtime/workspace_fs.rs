#![forbid(unsafe_code)]

pub mod inspection;
mod mutations;
pub mod publishing;

use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path};
use std::sync::Mutex;

use rustix::fd::{AsRawFd, OwnedFd};
use rustix::fs::{self, Dir, FileType, Mode, OFlags, ResolveFlags, Stat};
use rustix::io::Errno;

const MAX_FILE_BYTES: usize = 3 * 1024 * 1024;
pub const PLAN_LIMIT: usize = 1_048_576;

pub fn write_checkout_plan(
    root: &Path,
    path: &str,
    content: &[u8],
    stopped: impl Fn() -> bool,
) -> Result<(), FsError> {
    let root = fs::open(root, DIRECTORY | OFlags::NOFOLLOW, Mode::empty())?;
    mutations::write_plan_at(root, path, content, stopped)
}

#[cfg(test)]
#[test]
fn plan_write_is_confined_atomic_and_cancellable() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let file = ".artifacts/plans/review.md";
    let path = WorkspacePath::parse(file)?;
    write_checkout_plan(root.path(), file, b"# First", || false)?;
    let before = std::fs::File::open(root.path().join(file))?;
    write_checkout_plan(root.path(), file, b"# Revised", || false)?;
    assert!(write_checkout_plan(root.path(), file, b"# Stopped", || true).is_err());
    assert_eq!(
        read_checkout_file(root.path(), &path, PLAN_LIMIT)?,
        b"# Revised"
    );
    assert_eq!(io::read_to_string(before)?, "# First");
    std::os::unix::fs::symlink(outside.path(), root.path().join(".artifacts/plans/link.md"))?;
    assert!(
        write_checkout_plan(root.path(), ".artifacts/plans/link.md", b"attempt", || {
            false
        })
        .is_err()
    );
    assert!(
        write_checkout_plan(
            root.path(),
            ".artifacts/plans/../escape.md",
            b"attempt",
            || false
        )
        .is_err()
    );
    assert!(!root.path().join(".artifacts/escape.md").exists());
    Ok(())
}
const MAX_PATH_BYTES: usize = 2048;
const MAX_DEPTH: usize = 32;
const MAX_ENTRIES: usize = 1024;
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const CONTAINED: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);

#[derive(Debug, thiserror::Error)]
pub enum FsError {
    #[error("Unsafe workspace path or file type")]
    Unsafe,
    #[error("Workspace filesystem limit exceeded")]
    Limit,
    #[error("Path changed during the operation")]
    Changed,
    #[error(transparent)]
    System(#[from] Errno),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Debug)]
pub struct WorkspacePath(String);

impl WorkspacePath {
    pub fn parse(path: &str) -> Result<Self, FsError> {
        if path.is_empty() || path.contains('\0') {
            return Err(FsError::Unsafe);
        }
        if path.len() > MAX_PATH_BYTES {
            return Err(FsError::Limit);
        }
        let mut parts = Vec::new();
        for part in path.split('/').filter(|part| !matches!(*part, "" | ".")) {
            if matches!(part, ".." | ".git") || part.starts_with(".scarlett-write-") {
                return Err(FsError::Unsafe);
            }
            if parts.len() == MAX_DEPTH || part.len() > 255 {
                return Err(FsError::Limit);
            }
            parts.push(part);
        }
        Ok(Self(parts.join("/")))
    }

    pub fn absolute(&self) -> String {
        format!("/{}", self.0)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn name(&self) -> &str {
        if self.0.is_empty() { "." } else { &self.0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

impl EntryKind {
    pub fn wire(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
        }
    }
}

#[derive(Debug)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
}

#[derive(Debug)]
pub struct FileStat {
    pub kind: EntryKind,
    pub size: i64,
    pub modified_seconds: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FileFingerprint {
    device: u64,
    inode: u64,
    size: i64,
    modified_seconds: i64,
    modified_nanoseconds: u64,
    changed_seconds: i64,
    changed_nanoseconds: u64,
}

impl From<&Stat> for FileFingerprint {
    fn from(stat: &Stat) -> Self {
        Self {
            device: stat.st_dev,
            inode: stat.st_ino,
            size: stat.st_size,
            modified_seconds: stat.st_mtime,
            modified_nanoseconds: stat.st_mtime_nsec,
            changed_seconds: stat.st_ctime,
            changed_nanoseconds: stat.st_ctime_nsec,
        }
    }
}

pub struct WorkspaceWriter<'a>(pub(super) &'a Checkout);

#[derive(Debug)]
pub struct Checkout {
    root: OwnedFd,
    git: OwnedFd,
    system_root: OwnedFd,
    configured_parent: String,
    relative: String,
    keyword_index: Mutex<Option<super::workspace_lexical::WorkspaceIndex>>,
}

impl Checkout {
    pub(super) fn open(
        parent: &str,
        session_id: &str,
        basename: &str,
        materialized: &File,
    ) -> Result<Self, FsError> {
        let (system_root, configured_parent) = configured_root(parent, session_id)?;
        if !single_segment(basename) {
            return Err(FsError::Unsafe);
        }
        let relative = format!("{session_id}/{basename}");
        let root = checkout_root(&system_root, &configured_parent, &relative)?;
        same_stat(&fs::fstat(&root)?, &fs::fstat(materialized)?)?;
        let git = open_at(&root, ".git", DIRECTORY)?;
        Ok(Self {
            root,
            git,
            system_root,
            configured_parent,
            relative,
            keyword_index: Mutex::new(None),
        })
    }

    pub fn resolve_path(&self, path: &str) -> Result<WorkspacePath, FsError> {
        if path.len() > MAX_PATH_BYTES {
            return Err(FsError::Limit);
        }
        let prefix = format!("/{}/{}", self.configured_parent, self.relative);
        let relative = if path == prefix {
            "/"
        } else {
            path.strip_prefix(&prefix)
                .filter(|tail| tail.starts_with('/'))
                .map_or(path, |tail| tail)
        };
        WorkspacePath::parse(relative)
    }

    pub(super) fn is_current(&self) -> bool {
        checkout_root(&self.system_root, &self.configured_parent, &self.relative)
            .and_then(|current| same_fd(&self.root, &current))
            .and_then(|()| same_fd(&self.git, &open_at(&self.root, ".git", DIRECTORY)?))
            .is_ok()
    }

    fn directory(&self, path: &str) -> Result<OwnedFd, FsError> {
        open_at(&self.root, path, DIRECTORY)
    }

    fn metadata(&self, path: &str) -> Result<Stat, FsError> {
        let fd = open_at(&self.root, path, OFlags::PATH | OFlags::CLOEXEC)?;
        Ok(fs::fstat(fd)?)
    }

    pub fn read(&self, path: &WorkspacePath) -> Result<Vec<u8>, FsError> {
        self.read_bounded(path, MAX_FILE_BYTES)
    }

    pub fn read_bounded(&self, path: &WorkspacePath, max_bytes: usize) -> Result<Vec<u8>, FsError> {
        self.read_bytes(path, max_bytes.min(MAX_FILE_BYTES), false)
    }

    pub fn read_prefix(&self, path: &WorkspacePath, max_bytes: usize) -> Result<Vec<u8>, FsError> {
        self.read_bytes(path, max_bytes.min(MAX_FILE_BYTES), true)
    }

    fn read_bytes(
        &self,
        path: &WorkspacePath,
        limit: usize,
        prefix: bool,
    ) -> Result<Vec<u8>, FsError> {
        read_regular_at(&self.root, path, limit, prefix)
    }

    pub fn stat(&self, path: &WorkspacePath) -> Result<FileStat, FsError> {
        self.stat_with_fingerprint(path).map(|(stat, _)| stat)
    }

    pub(super) fn stat_with_fingerprint(
        &self,
        path: &WorkspacePath,
    ) -> Result<(FileStat, FileFingerprint), FsError> {
        let stat = self.metadata(path.name())?;
        let entry_kind = kind(&stat)?;
        let fingerprint = FileFingerprint::from(&stat);
        Ok((
            FileStat {
                kind: entry_kind,
                size: if entry_kind == EntryKind::File {
                    stat.st_size
                } else {
                    0
                },
                modified_seconds: stat.st_mtime,
            },
            fingerprint,
        ))
    }

    pub(super) fn invalidate_keyword_index(&self) {
        let mut index = self
            .keyword_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(current) = index.as_mut() {
            current.retain_indexed_documents();
        }
    }

    pub(super) fn keyword_index(
        &self,
    ) -> std::sync::MutexGuard<'_, Option<super::workspace_lexical::WorkspaceIndex>> {
        self.keyword_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn list(&self, path: &WorkspacePath, recursive: bool) -> Result<Vec<Entry>, FsError> {
        let mut entries = Vec::new();
        let mut pending = vec![String::new()];
        let mut budget = MAX_ENTRIES;
        while let Some(parent) = pending.pop() {
            let location = join(&path.0, &parent);
            let dir = self.directory(if location.is_empty() { "." } else { &location })?;
            for entry in Dir::read_from(dir)? {
                let entry = entry?;
                let name = entry.file_name().to_bytes();
                if matches!(name, b"." | b"..") {
                    continue;
                }
                budget = budget.checked_sub(1).ok_or(FsError::Limit)?;
                if name == b".git"
                    || name.starts_with(b".scarlett-write-")
                    || name.starts_with(b".skill-stage-")
                {
                    continue;
                }
                let Some(node) = self.entry(path, &parent, entry.file_name().to_str().ok())? else {
                    continue;
                };
                if recursive && node.kind == EntryKind::Directory {
                    pending.push(node.name.clone());
                }
                entries.push(node);
            }
        }
        entries.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        Ok(entries)
    }

    fn entry(
        &self,
        base: &WorkspacePath,
        parent: &str,
        leaf: Option<&str>,
    ) -> Result<Option<Entry>, FsError> {
        let Some(leaf) = leaf else { return Ok(None) };
        let name = join(parent, leaf);
        let path = WorkspacePath::parse(&join(&base.0, &name))?;
        let stat = match self.metadata(path.name()) {
            Ok(stat) => stat,
            Err(FsError::System(Errno::LOOP | Errno::XDEV | Errno::NOENT)) => return Ok(None),
            Err(error) => return Err(error),
        };
        match kind(&stat) {
            Ok(kind) => Ok(Some(Entry { name, kind })),
            Err(FsError::Unsafe) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

fn single_segment(value: &str) -> bool {
    !matches!(value, "" | "." | "..") && value.len() <= 255 && !value.contains(['/', '\0'])
}

fn configured_root(parent: &str, session_id: &str) -> Result<(OwnedFd, String), FsError> {
    let mut parts = Path::new(parent).components();
    if parts.next() != Some(Component::RootDir)
        || !parts
            .clone()
            .all(|part| matches!(part, Component::Normal(_)))
        || parts.next().is_none()
        || !single_segment(session_id)
    {
        return Err(FsError::Unsafe);
    }
    Ok((
        fs::open("/", DIRECTORY, Mode::empty())?,
        parent.trim_matches('/').to_owned(),
    ))
}

fn sandbox_parent(system_root: &OwnedFd, parent: &str) -> Result<OwnedFd, FsError> {
    Ok(fs::openat2(
        system_root,
        parent,
        DIRECTORY,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS,
    )?)
}

pub(super) fn materializer_directory(
    parent: &str,
    session: &str,
) -> Result<Option<OwnedFd>, FsError> {
    let (system_root, name) = configured_root(parent, session)?;
    let parent = sandbox_parent(&system_root, &name)?;
    require_owned(&parent)?;
    match open_at(&parent, session, DIRECTORY) {
        Ok(dir) => {
            require_owned(&dir)?;
            Ok(Some(dir))
        }
        Err(FsError::System(Errno::NOENT)) => Ok(None),
        Err(error) => Err(error),
    }
}

fn require_owned(dir: &OwnedFd) -> Result<(), FsError> {
    let stat = fs::fstat(dir)?;
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o022 != 0 {
        return Err(FsError::Unsafe);
    }
    Ok(())
}

fn checkout_root(system_root: &OwnedFd, parent: &str, relative: &str) -> Result<OwnedFd, FsError> {
    open_at(&sandbox_parent(system_root, parent)?, relative, DIRECTORY)
}

pub fn read_checkout_file(
    root: &Path,
    path: &WorkspacePath,
    limit: usize,
) -> Result<Vec<u8>, FsError> {
    let root = fs::open(root, DIRECTORY | OFlags::NOFOLLOW, Mode::empty())?;
    read_regular_at(&root, path, limit.min(MAX_FILE_BYTES), false)
}

fn read_regular_at(
    root: &OwnedFd,
    path: &WorkspacePath,
    limit: usize,
    prefix: bool,
) -> Result<Vec<u8>, FsError> {
    let pinned = open_at(root, path.name(), OFlags::PATH | OFlags::CLOEXEC)?;
    let expected = fs::fstat(&pinned)?;
    if kind(&expected)? != EntryKind::File {
        return Err(FsError::Unsafe);
    }
    let size = usize::try_from(expected.st_size).map_err(|_| FsError::Limit)?;
    if !prefix && size > limit {
        return Err(FsError::Limit);
    }
    let file = reopen_regular(&pinned, &expected)?;
    let mut bytes = Vec::with_capacity(size.min(limit));
    let cap = if prefix { limit } else { limit + 1 };
    File::from(file).take(cap as u64).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(FsError::Limit);
    }
    Ok(bytes)
}

fn reopen_regular(pinned: &OwnedFd, expected: &Stat) -> Result<OwnedFd, FsError> {
    let proc = fs::open("/proc/self/fd", DIRECTORY | OFlags::NOFOLLOW, Mode::empty())?;
    if fs::fstatfs(&proc)?.f_type != fs::PROC_SUPER_MAGIC {
        return Err(FsError::Unsafe);
    }
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = fs::openat(proc, pinned.as_raw_fd().to_string(), flags, Mode::empty())?;
    let current = fs::fstat(&file)?;
    same_stat(expected, &current)?;
    kind(&current)?;
    Ok(file)
}

fn open_at(dir: &OwnedFd, path: &str, flags: OFlags) -> Result<OwnedFd, FsError> {
    Ok(fs::openat2(dir, path, flags, Mode::empty(), CONTAINED)?)
}

fn same_fd(first: &OwnedFd, second: &OwnedFd) -> Result<(), FsError> {
    same_stat(&fs::fstat(first)?, &fs::fstat(second)?)
}

fn same_stat(first: &Stat, second: &Stat) -> Result<(), FsError> {
    if first.st_dev == second.st_dev && first.st_ino == second.st_ino {
        Ok(())
    } else {
        Err(FsError::Changed)
    }
}

fn kind(stat: &Stat) -> Result<EntryKind, FsError> {
    match FileType::from_raw_mode(stat.st_mode) {
        FileType::Directory => Ok(EntryKind::Directory),
        FileType::RegularFile if stat.st_nlink == 1 => Ok(EntryKind::File),
        _ => Err(FsError::Unsafe),
    }
}

fn join(parent: &str, child: &str) -> String {
    match (parent.is_empty(), child.is_empty()) {
        (true, _) => child.to_owned(),
        (_, true) => parent.to_owned(),
        _ => format!("{parent}/{child}"),
    }
}
