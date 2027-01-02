use std::fs::File;
use std::io::Write;

use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, Dir, Mode, OFlags, RenameFlags, Stat};
use rustix::io::Errno;

use super::{
    DIRECTORY, EntryKind, FsError, MAX_ENTRIES, MAX_FILE_BYTES, WorkspacePath, WorkspaceWriter,
    join, kind, open_at, same_stat,
};

impl WorkspaceWriter<'_> {
    pub fn checkout(&self) -> &super::Checkout {
        self.0
    }

    pub fn replace_directory(&self, raw: &str, files: &[(String, Vec<u8>)]) -> Result<(), FsError> {
        if files.is_empty() || files.len() > MAX_ENTRIES {
            return Err(FsError::Limit);
        }
        let target = self.0.resolve_path(raw)?;
        if target.0.is_empty() {
            return Err(FsError::Unsafe);
        }
        let mut paths = std::collections::HashSet::with_capacity(files.len());
        let mut total = 0usize;
        for (raw, content) in files {
            let path = WorkspacePath::parse(raw)?;
            if path.0.is_empty() || content.len() > MAX_FILE_BYTES || !paths.insert(path.0.clone())
            {
                return Err(FsError::Limit);
            }
            total = total
                .checked_add(content.len())
                .filter(|size| *size <= 16 * 1024 * 1024)
                .ok_or(FsError::Limit)?;
        }
        let mut sorted: Vec<&String> = paths.iter().collect();
        sorted.sort();
        for window in sorted.windows(2) {
            let (first, second) = (window[0], window[1]);
            if second
                .strip_prefix(first)
                .is_some_and(|rest| rest.starts_with('/'))
            {
                return Err(FsError::Unsafe);
            }
        }
        let temporary = format!(".skill-stage-{}", uuid::Uuid::new_v4());
        fs::mkdirat(&self.0.root, temporary.as_str(), Mode::RWXU)?;
        if let Err(error) = fs::fsync(&self.0.root) {
            cleanup_stage(self, &temporary);
            let _ = fs::fsync(&self.0.root);
            return Err(error.into());
        }
        let staged = (|| -> Result<(), FsError> {
            let root = open_at(&self.0.root, temporary.as_str(), DIRECTORY)?;
            for (raw, content) in files {
                let path = WorkspacePath::parse(raw)?;
                let mut current = root.try_clone()?;
                if let Some((prefix, _)) = path.0.rsplit_once('/') {
                    for segment in prefix.split('/') {
                        match fs::mkdirat(&current, segment, Mode::RWXU) {
                            Ok(()) => fs::fsync(&current)?,
                            Err(Errno::EXIST) => (),
                            Err(error) => return Err(error.into()),
                        }
                        current = open_at(&current, segment, DIRECTORY)?;
                    }
                }
                let name = path.0.rsplit('/').next().ok_or(FsError::Unsafe)?;
                let mut file = File::from(fs::openat2(
                    &current,
                    name,
                    OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                    Mode::from_raw_mode(0o600),
                    super::CONTAINED,
                )?);
                file.write_all(content)?;
                file.sync_all()?;
                fs::fsync(current)?;
            }
            fs::fsync(root)?;
            Ok(())
        })();
        if let Err(error) = staged {
            cleanup_stage(self, &temporary);
            let _ = fs::fsync(&self.0.root);
            return Err(error);
        }
        let staged_identity = match open_at(
            &self.0.root,
            temporary.as_str(),
            OFlags::PATH | OFlags::CLOEXEC,
        ) {
            Ok(identity) => identity,
            Err(error) => {
                cleanup_stage(self, &temporary);
                let _ = fs::fsync(&self.0.root);
                return Err(error);
            }
        };
        let staged_stat = match fs::fstat(&staged_identity) {
            Ok(stat) => stat,
            Err(error) => {
                cleanup_stage(self, &temporary);
                let _ = fs::fsync(&self.0.root);
                return Err(error.into());
            }
        };
        let mut created = Vec::new();
        let mut preserve_stage = false;
        let publish = (|| -> Result<(), FsError> {
            let mut parent_path = String::new();
            if let Some((prefix, _)) = target.0.rsplit_once('/') {
                for segment in prefix.split('/') {
                    parent_path = join(&parent_path, segment);
                    match self.mkdir(&parent_path, false) {
                        Ok(()) => created.push(parent_path.clone()),
                        Err(FsError::System(Errno::EXIST)) => {
                            self.0.directory(&parent_path)?;
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
            let (parent, leaf) = self.parent(&target, false)?;
            let existing = match self.0.metadata(target.name()) {
                Ok(stat) if kind(&stat)? == EntryKind::Directory => Some(stat),
                Ok(_) => return Err(FsError::Changed),
                Err(FsError::System(Errno::NOENT)) => None,
                Err(error) => return Err(error),
            };
            match &existing {
                Some(_) => fs::renameat_with(
                    &self.0.root,
                    temporary.as_str(),
                    &parent,
                    leaf,
                    RenameFlags::EXCHANGE,
                )?,
                None => fs::renameat_with(
                    &self.0.root,
                    temporary.as_str(),
                    &parent,
                    leaf,
                    RenameFlags::NOREPLACE,
                )?,
            }
            let rollback = || match existing.as_ref() {
                Some(_) => fs::renameat_with(
                    &self.0.root,
                    temporary.as_str(),
                    &parent,
                    leaf,
                    RenameFlags::EXCHANGE,
                ),
                None => fs::renameat_with(
                    &parent,
                    leaf,
                    &self.0.root,
                    temporary.as_str(),
                    RenameFlags::NOREPLACE,
                ),
            };
            let published = open_at(&parent, leaf, OFlags::PATH | OFlags::CLOEXEC)?;
            if same_stat(&staged_stat, &fs::fstat(&published)?).is_err() {
                preserve_stage = true;
                return Err(FsError::Changed);
            }
            let displaced = if existing.is_some() {
                let displaced = open_at(
                    &self.0.root,
                    temporary.as_str(),
                    OFlags::PATH | OFlags::CLOEXEC,
                )?;
                let stat = fs::fstat(&displaced)?;
                let same_directory = existing
                    .as_ref()
                    .is_some_and(|expected| same_stat(expected, &stat).is_ok())
                    && kind(&stat).is_ok_and(|kind| kind == EntryKind::Directory);
                if !same_directory {
                    if rollback().is_err() {
                        preserve_stage = true;
                    } else {
                        fs::fsync(&parent)?;
                    }
                    return Err(FsError::Changed);
                }
                Some(displaced)
            } else {
                None
            };
            if let Err(error) = fs::fsync(&parent) {
                if rollback().is_err() {
                    preserve_stage = true;
                } else {
                    fs::fsync(&parent)?;
                }
                return Err(error.into());
            }
            drop(displaced);
            Ok(())
        })();
        if let Err(error) = publish {
            self.0.invalidate_keyword_index();
            if !preserve_stage {
                cleanup_stage(self, &temporary);
            }
            for created_path in created.into_iter().rev() {
                if let Err(cleanup) = self.delete(&created_path, false, true) {
                    tracing::warn!(%cleanup, "Could not remove empty workspace parent");
                }
            }
            return Err(error);
        }
        if let Err(error) = self.delete(&temporary, true, true) {
            tracing::warn!(%error, "Could not remove replaced workspace directory");
        }
        self.0.invalidate_keyword_index();
        Ok(())
    }

    pub fn write_file(&self, raw: &str, content: &[u8], recursive: bool) -> Result<(), FsError> {
        if content.len() > MAX_FILE_BYTES {
            return Err(FsError::Limit);
        }
        let path = self.0.resolve_path(raw)?;
        let (dir, leaf) = self.parent(&path, recursive)?;
        let result = write_at(&dir, leaf, content, || false);
        self.0.invalidate_keyword_index();
        result
    }

    pub fn write_plan(
        &self,
        raw: &str,
        content: &[u8],
        stopped: impl Fn() -> bool,
    ) -> Result<(), FsError> {
        let result = write_plan_at(self.0.directory(".")?, raw, content, stopped);
        self.0.invalidate_keyword_index();
        result
    }
    pub fn mkdir(&self, raw: &str, recursive: bool) -> Result<(), FsError> {
        let path = self.0.resolve_path(raw)?;
        let (dir, leaf) = self.parent(&path, recursive)?;
        match fs::mkdirat(&dir, leaf, Mode::RWXU) {
            Ok(()) => {
                if let Err(error) = fs::fsync(dir) {
                    self.0.invalidate_keyword_index();
                    return Err(error.into());
                }
                self.0.invalidate_keyword_index();
            }
            Err(Errno::EXIST) if recursive => {
                open_at(&dir, leaf, DIRECTORY)?;
            }
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    pub fn delete(&self, raw: &str, recursive: bool, force: bool) -> Result<(), FsError> {
        let path = self.0.resolve_path(raw)?;
        if path.0.is_empty() {
            return Err(FsError::Unsafe);
        }
        let stat = match self.0.metadata(path.name()) {
            Err(FsError::System(Errno::NOENT)) if force => return Ok(()),
            result => result?,
        };
        let mut nodes = vec![(path, stat)];
        let mut next = 0;
        while recursive && next < nodes.len() {
            let (path, stat) = &nodes[next];
            if kind(stat)? == EntryKind::Directory {
                let dir = self.0.directory(path.name())?;
                same_stat(stat, &fs::fstat(&dir)?)?;
                let base = path.0.clone();
                for entry in Dir::read_from(dir)? {
                    let entry = entry?;
                    let leaf = entry.file_name().to_str().map_err(|_| FsError::Unsafe)?;
                    if matches!(leaf, "." | "..") {
                        continue;
                    }
                    if nodes.len() > MAX_ENTRIES {
                        return Err(FsError::Limit);
                    }
                    let child = WorkspacePath::parse(&join(&base, leaf))?;
                    let stat = self.0.metadata(child.name())?;
                    nodes.push((child, stat));
                }
            }
            next += 1;
        }
        for (path, stat) in nodes.into_iter().rev() {
            let (dir, leaf) = self.parent(&path, false)?;
            let flags = match kind(&stat)? {
                EntryKind::File => AtFlags::empty(),
                EntryKind::Directory => AtFlags::REMOVEDIR,
            };
            verify(&dir, leaf, &stat)?;
            fs::unlinkat(&dir, leaf, flags)?;
            self.0.invalidate_keyword_index();
            if let Err(error) = fs::fsync(dir) {
                return Err(error.into());
            }
        }
        Ok(())
    }

    fn parent<'a>(
        &self,
        path: &'a WorkspacePath,
        recursive: bool,
    ) -> Result<(OwnedFd, &'a str), FsError> {
        if path.0.is_empty() {
            return Err(FsError::Unsafe);
        }
        let Some((prefix, leaf)) = path.0.rsplit_once('/') else {
            return Ok((self.0.directory(".")?, path.name()));
        };
        if !recursive {
            return Ok((self.0.directory(prefix)?, leaf));
        }
        let mut current = self.0.directory(".")?;
        for segment in prefix.split('/') {
            match fs::mkdirat(&current, segment, Mode::RWXU) {
                Ok(()) => fs::fsync(&current)?,
                Err(Errno::EXIST) => (),
                Err(error) => return Err(error.into()),
            }
            current = open_at(&current, segment, DIRECTORY)?;
        }
        Ok((current, leaf))
    }
}

pub(super) fn write_plan_at(
    mut dir: OwnedFd,
    raw: &str,
    content: &[u8],
    stopped: impl Fn() -> bool,
) -> Result<(), FsError> {
    let leaf = raw
        .strip_prefix(".artifacts/plans/")
        .ok_or(FsError::Unsafe)?;
    if !(leaf.ends_with(".md") || leaf.ends_with(".contract.json"))
        || leaf.len() > 255
        || leaf.contains(['/', '\\', '\0'])
        || leaf.starts_with(".scarlett-write-")
    {
        return Err(FsError::Unsafe);
    }
    if content.len() > super::PLAN_LIMIT {
        return Err(FsError::Limit);
    }
    if std::str::from_utf8(content).map_or(true, |value| value.trim().is_empty()) || stopped() {
        return Err(FsError::Unsafe);
    }
    for segment in [".artifacts", "plans"] {
        match fs::mkdirat(&dir, segment, Mode::RWXU) {
            Ok(()) => fs::fsync(&dir)?,
            Err(Errno::EXIST) => (),
            Err(error) => return Err(error.into()),
        }
        dir = open_at(&dir, segment, DIRECTORY)?;
    }
    write_at(&dir, leaf, content, stopped)
}

fn write_at(
    dir: &OwnedFd,
    leaf: &str,
    content: &[u8],
    stopped: impl Fn() -> bool,
) -> Result<(), FsError> {
    let existing = match open_at(dir, leaf, OFlags::PATH | OFlags::CLOEXEC) {
        Ok(fd) => {
            let stat = fs::fstat(fd)?;
            if kind(&stat)? != EntryKind::File {
                return Err(FsError::Changed);
            }
            Some(stat)
        }
        Err(FsError::System(Errno::NOENT)) => None,
        Err(error) => return Err(error),
    };
    let temporary = format!(".scarlett-write-{}", uuid::Uuid::new_v4());
    let stage = temporary.as_str();
    let mut file = File::from(fs::openat2(
        dir,
        stage,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
        super::CONTAINED,
    )?);
    let result = (|| {
        file.write_all(content)?;
        if let Some(stat) = &existing {
            fs::fchmod(&file, Mode::from_raw_mode(stat.st_mode & 0o777))?;
        }
        file.sync_all()?;
        if stopped() {
            return Err(FsError::Changed);
        }
        if let Some(stat) = existing {
            verify(dir, leaf, &stat)?;
            fs::renameat(dir, stage, dir, leaf)?;
        } else {
            fs::renameat_with(dir, stage, dir, leaf, RenameFlags::NOREPLACE)?;
        }
        Ok(())
    })();
    if result.is_err() {
        if let Err(cleanup) = fs::unlinkat(dir, stage, AtFlags::empty())
            && cleanup != Errno::NOENT
        {
            tracing::warn!(%cleanup, "Could not remove workspace staging file");
        }
        return result;
    }
    fs::fsync(dir)?;
    Ok(())
}

fn cleanup_stage(writer: &WorkspaceWriter<'_>, temporary: &str) {
    if let Err(error) = writer.delete(temporary, true, true) {
        tracing::warn!(%error, "Could not remove staged workspace directory");
    }
}

fn verify(parent: &OwnedFd, leaf: &str, expected: &Stat) -> Result<(), FsError> {
    let current = open_at(parent, leaf, OFlags::PATH | OFlags::CLOEXEC)?;
    let stat = fs::fstat(current)?;
    kind(&stat)?;
    same_stat(&stat, expected)
}
