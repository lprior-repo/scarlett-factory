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

    pub fn write_file(&self, raw: &str, content: &[u8], recursive: bool) -> Result<(), FsError> {
        if content.len() > MAX_FILE_BYTES {
            return Err(FsError::Limit);
        }
        let path = self.0.resolve_path(raw)?;
        let (dir, leaf) = self.parent(&path, recursive)?;
        let existing = match self.0.metadata(path.name()) {
            Ok(stat) if kind(&stat)? == EntryKind::File => Some(stat),
            Ok(_) => return Err(FsError::Changed),
            Err(FsError::System(Errno::NOENT)) => None,
            Err(error) => return Err(error),
        };
        let temporary = format!(".scarlett-write-{}", uuid::Uuid::new_v4());
        let stage = temporary.as_str();
        let mut file = File::from(fs::openat2(
            &dir,
            stage,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
            super::CONTAINED,
        )?);
        let result = (|| -> Result<(), FsError> {
            file.write_all(content)?;
            if let Some(stat) = &existing {
                fs::fchmod(&file, Mode::from_raw_mode(stat.st_mode & 0o777))?;
            }
            file.sync_all()?;
            if let Some(stat) = existing {
                verify(&dir, leaf, &stat)?;
                fs::renameat(&dir, stage, &dir, leaf)?;
            } else {
                fs::renameat_with(&dir, stage, &dir, leaf, RenameFlags::NOREPLACE)?;
            }
            Ok(())
        })();
        if let Err(error) = result {
            if let Err(cleanup) = fs::unlinkat(&dir, stage, AtFlags::empty())
                && cleanup != Errno::NOENT
            {
                tracing::warn!(%cleanup, "Could not remove workspace staging file");
            }
            return Err(error);
        }
        fs::fsync(dir)?;
        Ok(())
    }

    pub fn mkdir(&self, raw: &str, recursive: bool) -> Result<(), FsError> {
        let path = self.0.resolve_path(raw)?;
        let (dir, leaf) = self.parent(&path, recursive)?;
        match fs::mkdirat(&dir, leaf, Mode::RWXU) {
            Ok(()) => fs::fsync(dir)?,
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
            fs::fsync(dir)?;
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

fn verify(parent: &OwnedFd, leaf: &str, expected: &Stat) -> Result<(), FsError> {
    let current = open_at(parent, leaf, OFlags::PATH | OFlags::CLOEXEC)?;
    let stat = fs::fstat(current)?;
    kind(&stat)?;
    same_stat(&stat, expected)
}
