#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Component, Path};

use rustix::fd::{AsRawFd, OwnedFd};
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, ResolveFlags, Stat};
use rustix::io::Errno;

pub const MAX_FILE_BYTES: usize = 3 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 2048;
const MAX_DEPTH: usize = 32;
const MAX_ENTRIES: usize = 1024;
const DIRECTORY: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
const SAFE_FILE_MODE: Mode = Mode::RUSR.union(Mode::WUSR).union(Mode::XUSR)
    .union(Mode::RGRP).union(Mode::WGRP).union(Mode::XGRP)
    .union(Mode::ROTH).union(Mode::WOTH).union(Mode::XOTH);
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
    #[error("Invalid base64 content")]
    InvalidEncoding,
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

    fn name(&self) -> &str {
        if self.0.is_empty() { "." } else { &self.0 }
    }

    fn split(&self) -> Result<(&str, &str), FsError> {
        if self.0.is_empty() {
            return Err(FsError::Unsafe);
        }
        Ok(self.0.rsplit_once('/').map_or((".", self.0.as_str()), |pair| pair))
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

#[derive(Debug)]
pub struct Checkout {
    root: OwnedFd,
    system_root: OwnedFd,
    configured_parent: String,
    relative: String,
}

impl Checkout {
    pub(super) fn open(parent: &str, session_id: &str, basename: &str, materialized: &File) -> Result<Self, FsError> {
        let mut parts = Path::new(parent).components();
        if parts.next() != Some(Component::RootDir)
            || !parts.clone().all(|part| matches!(part, Component::Normal(_)))
            || parts.next().is_none()
            || !single_segment(session_id)
            || !single_segment(basename)
        {
            return Err(FsError::Unsafe);
        }
        let system_root = fs::open("/", DIRECTORY, Mode::empty())?;
        let configured_parent = parent.trim_matches('/').to_owned();
        let relative = format!("{session_id}/{basename}");
        let root = checkout_root(&system_root, &configured_parent, &relative)?;
        same_stat(&fs::fstat(&root)?, &fs::fstat(materialized)?)?;
        open_at(&root, ".git", DIRECTORY)?;
        Ok(Self { root, system_root, configured_parent, relative })
    }

    pub fn resolve_path(&self, path: &str) -> Result<WorkspacePath, FsError> {
        if path.len() > MAX_PATH_BYTES {
            return Err(FsError::Limit);
        }
        let prefix = format!("/{}/{}", self.configured_parent, self.relative);
        let relative = if path == prefix {
            "/"
        } else {
            path.strip_prefix(&prefix).filter(|tail| tail.starts_with('/')).map_or(path, |tail| tail)
        };
        WorkspacePath::parse(relative)
    }

    pub(super) fn is_current(&self) -> bool {
        checkout_root(&self.system_root, &self.configured_parent, &self.relative)
            .and_then(|current| same_fd(&self.root, &current))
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
        let pinned = open_at(&self.root, path.name(), OFlags::PATH | OFlags::CLOEXEC)?;
        let expected = fs::fstat(&pinned)?;
        if kind(&expected)? != EntryKind::File {
            return Err(FsError::Unsafe);
        }
        let size = usize::try_from(expected.st_size).map_err(|_| FsError::Limit)?;
        if size > MAX_FILE_BYTES {
            return Err(FsError::Limit);
        }
        let file = reopen_regular(&pinned, &expected)?;
        let mut bytes = Vec::with_capacity(size);
        File::from(file).take((MAX_FILE_BYTES + 1) as u64).read_to_end(&mut bytes)?;
        if bytes.len() > MAX_FILE_BYTES {
            return Err(FsError::Limit);
        }
        Ok(bytes)
    }

    pub fn stat(&self, path: &WorkspacePath) -> Result<FileStat, FsError> {
        let stat = self.metadata(path.name())?;
        let kind = kind(&stat)?;
        Ok(FileStat {
            kind,
            size: if kind == EntryKind::File { stat.st_size } else { 0 },
            modified_seconds: stat.st_mtime,
        })
    }

    pub fn write(&self, path: &WorkspacePath, bytes: &[u8], recursive: bool) -> Result<(), FsError> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err(FsError::Limit);
        }
        let (parent, leaf) = path.split()?;
        let dir = self.ensure_directory(parent, recursive)?;
        let previous = match self.metadata(path.name()) {
            Ok(stat) if kind(&stat)? == EntryKind::File => Some(stat),
            Ok(_) => return Err(FsError::Unsafe),
            Err(FsError::System(Errno::NOENT)) => None,
            Err(error) => return Err(error),
        };
        let temp = format!(".scarlett-write-{}", uuid::Uuid::new_v4());
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mode = previous.as_ref().map_or(Mode::RUSR | Mode::WUSR, |stat| {
            Mode::from_raw_mode(stat.st_mode) & SAFE_FILE_MODE
        });
        if !self.is_current() {
            return Err(FsError::Changed);
        }
        same_fd(&dir, &self.directory(parent)?)?;
        let file = File::from(fs::openat2(&dir, &temp, flags, mode, CONTAINED)?);
        let result = self.publish_write(parent, leaf, &dir, &temp, file, bytes, previous.as_ref());
        if result.is_err() {
            match fs::unlinkat(&dir, &temp, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {},
                Err(error) => tracing::warn!(%error, "workspace write cleanup failed"),
            }
        }
        result
    }

    fn publish_write(
        &self,
        parent: &str,
        leaf: &str,
        dir: &OwnedFd,
        temp: &str,
        mut file: File,
        bytes: &[u8],
        previous: Option<&Stat>,
    ) -> Result<(), FsError> {
        file.write_all(bytes)?;
        if !self.is_current() {
            return Err(FsError::Changed);
        }
        let current_dir = self.directory(parent)?;
        same_fd(dir, &current_dir)?;
        let temporary = fs::statat(dir, temp, AtFlags::SYMLINK_NOFOLLOW)?;
        same_stat(&fs::fstat(&file)?, &temporary)?;
        if let Some(previous) = previous {
            let current = fs::statat(dir, leaf, AtFlags::SYMLINK_NOFOLLOW)?;
            same_stat(previous, &current)?;
            kind(&current)?;
            fs::renameat(dir, temp, dir, leaf)?;
        } else {
            fs::renameat_with(dir, temp, dir, leaf, RenameFlags::NOREPLACE)?;
        }
        Ok(())
    }

    fn ensure_directory(&self, path: &str, recursive: bool) -> Result<OwnedFd, FsError> {
        if !recursive || path == "." {
            return self.directory(path);
        }
        let mut prefix = String::new();
        let mut dir = self.directory(".")?;
        for name in path.split('/') {
            let parent = if prefix.is_empty() { "." } else { &prefix };
            if !self.is_current() {
                return Err(FsError::Changed);
            }
            let current = self.directory(parent)?;
            same_fd(&dir, &current)?;
            match fs::mkdirat(&current, name, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => {},
                Err(error) => return Err(error.into()),
            }
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(name);
            dir = self.directory(&prefix)?;
        }
        Ok(dir)
    }

    pub fn mkdir(&self, path: &WorkspacePath, recursive: bool) -> Result<(), FsError> {
        let (parent, leaf) = path.split()?;
        if recursive {
            return self.ensure_directory(path.name(), true).map(drop);
        }
        let dir = self.directory(parent)?;
        if !self.is_current() {
            return Err(FsError::Changed);
        }
        same_fd(&dir, &self.directory(parent)?)?;
        Ok(fs::mkdirat(dir, leaf, Mode::RWXU)?)
    }

    pub fn list(&self, path: &WorkspacePath, recursive: bool) -> Result<Vec<Entry>, FsError> {
        let entries = self.tree(path, recursive, false)?;
        Ok(entries.into_iter().map(|node| Entry { name: node.name, kind: node.kind }).collect())
    }

    fn tree(&self, path: &WorkspacePath, recursive: bool, strict: bool) -> Result<Vec<Node>, FsError> {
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
                if !strict && (name == b".git" || name.starts_with(b".scarlett-write-")) {
                    continue;
                }
                let Some(node) = self.node(path, &parent, entry.file_name().to_str().ok(), strict)? else {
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

    fn node(&self, base: &WorkspacePath, parent: &str, leaf: Option<&str>, strict: bool) -> Result<Option<Node>, FsError> {
        let Some(leaf) = leaf else {
            return if strict { Err(FsError::Unsafe) } else { Ok(None) };
        };
        let name = join(parent, leaf);
        let path = WorkspacePath::parse(&join(&base.0, &name))?;
        let stat = match self.metadata(path.name()) {
            Ok(stat) => stat,
            Err(FsError::System(Errno::LOOP | Errno::XDEV | Errno::NOENT)) if !strict => return Ok(None),
            Err(error) => return Err(error),
        };
        match kind(&stat) {
            Ok(kind) => Ok(Some(Node { name, path, kind, stat })),
            Err(FsError::Unsafe) if !strict => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn delete(&self, path: &WorkspacePath, recursive: bool, force: bool) -> Result<(), FsError> {
        path.split()?;
        let stat = match self.metadata(path.name()) {
            Ok(stat) => stat,
            Err(FsError::System(Errno::NOENT)) if force => return Ok(()),
            Err(error) => return Err(error),
        };
        let kind = kind(&stat)?;
        if recursive && kind == EntryKind::Directory {
            for node in self.tree(path, true, true)?.into_iter().rev() {
                self.remove(&node.path, node.kind, &node.stat)?;
            }
        }
        self.remove(path, kind, &stat)
    }

    fn remove(&self, path: &WorkspacePath, kind: EntryKind, expected: &Stat) -> Result<(), FsError> {
        let (parent, leaf) = path.split()?;
        if !self.is_current() {
            return Err(FsError::Changed);
        }
        let dir = self.directory(parent)?;
        let current = self.metadata(path.name())?;
        same_stat(expected, &current)?;
        let at_leaf = fs::statat(&dir, leaf, AtFlags::SYMLINK_NOFOLLOW)?;
        same_stat(&current, &at_leaf)?;
        same_fd(&dir, &self.directory(parent)?)?;
        let flags = if kind == EntryKind::Directory { AtFlags::REMOVEDIR } else { AtFlags::empty() };
        Ok(fs::unlinkat(dir, leaf, flags)?)
    }
}

struct Node {
    name: String,
    path: WorkspacePath,
    kind: EntryKind,
    stat: Stat,
}

fn single_segment(value: &str) -> bool {
    !matches!(value, "" | "." | "..") && value.len() <= 255 && !value.contains(['/', '\0'])
}

fn checkout_root(system_root: &OwnedFd, parent: &str, relative: &str) -> Result<OwnedFd, FsError> {
    let parent = fs::openat2(system_root, parent, DIRECTORY, Mode::empty(), ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS)?;
    open_at(&parent, relative, DIRECTORY)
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
