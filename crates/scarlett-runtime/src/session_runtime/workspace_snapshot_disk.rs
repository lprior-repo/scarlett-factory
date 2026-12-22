use std::ffi::{CStr, CString};
use std::fs::{File, Permissions};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rustix::fs::{
    self, AtFlags, Dir, FileType, FlockOperation, Mode, OFlags, RenameFlags, ResolveFlags,
    StatxFlags, XattrFlags,
};
use rustix::io::Errno;
use sha2::{Digest, Sha256};

use super::workspace_fs::{FsError, materializer_directory};
use super::workspace_registration::{PublishError, SnapshotPolicy};

const MARKER: &str = "user.scarlett.workspace-snapshot-v1";
const READY: &str = "user.scarlett.workspace-editable-ready-v1";
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const CONTAINED: ResolveFlags = ResolveFlags::BENEATH
    .union(ResolveFlags::NO_SYMLINKS)
    .union(ResolveFlags::NO_XDEV);
const CLEANUP_MAX_ENTRIES: usize = 65_536;
const CLEANUP_MAX_DEPTH: usize = 64;

#[derive(Debug)]
pub(super) struct OwnedSnapshot {
    pub(super) policy: SnapshotPolicy,
    session_dir: File,
    basename: String,
    fd: File,
    marker: [u8; 32],
}

impl OwnedSnapshot {
    pub(super) fn acquire(
        parent: &str,
        session: &str,
        basename: String,
        policy: SnapshotPolicy,
    ) -> Result<(Self, bool), PublishError> {
        let scope = match policy {
            SnapshotPolicy::Pinned(scope) => scope,
            SnapshotPolicy::Editable(scope) => {
                let mut digest = Sha256::new();
                digest.update(b"scarlett-editable-workspace-v1\0");
                digest.update(scope);
                digest.finalize().into()
            }
        };
        let session_dir =
            materializer_directory(parent, session)?.ok_or(PublishError::Unavailable)?;
        match fs::flock(&session_dir, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => (),
            Err(Errno::AGAIN) => return Err(PublishError::Busy),
            Err(error) => return Err(FsError::from(error).into()),
        }
        let (fd, marker, restored) = match open_directory(&session_dir, basename.as_str()) {
            Ok(fd) => {
                let marker = marker_for(&fd, scope)?;
                require_marker(&fd, &marker)?;
                if matches!(policy, SnapshotPolicy::Editable(_)) {
                    let mut ready = [0_u8; 32];
                    if !matches!(fs::fgetxattr(&fd, READY, ready.as_mut_slice()), Ok(32))
                        || ready != marker
                    {
                        return Err(PublishError::Unavailable);
                    }
                    (fd, marker, true)
                } else {
                    clear_tree(&fd)?;
                    require_empty(&fd)?;
                    (fd, marker, false)
                }
            }
            Err(Errno::NOENT) => {
                let (fd, marker) = create_owned_root(&session_dir, &basename, scope)?;
                (fd, marker, false)
            }
            Err(error) => return Err(FsError::from(error).into()),
        };
        Ok((
            Self {
                policy,
                session_dir: session_dir.into(),
                basename,
                fd: fd.into(),
                marker,
            },
            restored,
        ))
    }

    pub(super) fn mark_ready(&self) -> Result<(), PublishError> {
        if matches!(self.policy, SnapshotPolicy::Editable(_)) {
            fs::fsetxattr(&self.fd, READY, &self.marker, XattrFlags::CREATE)
                .map_err(FsError::from)?;
            fs::fsync(&self.fd).map_err(FsError::from)?;
        }
        Ok(())
    }

    pub(super) fn file(&self) -> &File {
        &self.fd
    }

    pub(super) fn session_lock(&self) -> &File {
        &self.session_dir
    }

    pub(super) fn target(&self) -> PathBuf {
        directory_path(&self.session_dir).join(&self.basename)
    }

    pub(super) fn remove(self) -> Result<(), PublishError> {
        let current = match open_directory(&self.session_dir, self.basename.as_str()) {
            Ok(dir) => dir,
            Err(Errno::NOENT) => return Ok(()),
            Err(error) => return Err(FsError::from(error).into()),
        };
        let actual = fs::fstat(&current).map_err(FsError::from)?;
        let expected = fs::fstat(&self.fd).map_err(FsError::from)?;
        if (actual.st_dev, actual.st_ino) != (expected.st_dev, expected.st_ino) {
            return Err(PublishError::Unavailable);
        }
        require_marker(&current, &self.marker)?;
        clear_tree(&current)?;
        fs::unlinkat(
            &self.session_dir,
            self.basename.as_str(),
            AtFlags::REMOVEDIR,
        )
        .map_err(FsError::from)?;
        Ok(())
    }
}

fn create_owned_root(
    session: &OwnedFd,
    name: &str,
    scope: [u8; 32],
) -> Result<(OwnedFd, [u8; 32]), PublishError> {
    let stage = tempfile::Builder::new()
        .prefix(".scarlett-owner-")
        .rand_bytes(16)
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(directory_path(session))
        .map_err(FsError::from)?;
    let leaf = stage.path().file_name().ok_or(FsError::Unsafe)?;
    let fd = open_directory(session, Path::new(leaf)).map_err(FsError::from)?;
    let marker = marker_for(&fd, scope)?;
    fs::fsetxattr(&fd, MARKER, &marker, XattrFlags::CREATE).map_err(FsError::from)?;
    fs::fsync(&fd).map_err(FsError::from)?;
    fs::renameat_with(
        session,
        Path::new(leaf),
        session,
        name,
        RenameFlags::NOREPLACE,
    )
    .map_err(FsError::from)?;
    let _old_path = stage.keep();
    fs::fsync(session).map_err(FsError::from)?;
    Ok((fd, marker))
}

fn marker_for(dir: &OwnedFd, scope: [u8; 32]) -> Result<[u8; 32], PublishError> {
    let stat = fs::fstat(dir).map_err(FsError::from)?;
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o077 != 0 {
        return Err(PublishError::Unavailable);
    }
    let mask = StatxFlags::BTIME | StatxFlags::INO;
    let stat = fs::statx(dir, "", AtFlags::EMPTY_PATH, mask).map_err(FsError::from)?;
    if stat.stx_mask & mask.bits() != mask.bits() {
        return Err(PublishError::Unavailable);
    }
    let mut marker = Sha256::new();
    marker.update(scope);
    marker.update(stat.stx_ino.to_be_bytes());
    marker.update(stat.stx_btime.tv_sec.to_be_bytes());
    marker.update(stat.stx_btime.tv_nsec.to_be_bytes());
    Ok(marker.finalize().into())
}

fn require_marker(dir: &OwnedFd, expected: &[u8; 32]) -> Result<(), PublishError> {
    let mut saved = [0_u8; 32];
    match fs::fgetxattr(dir, MARKER, saved.as_mut_slice()) {
        Ok(32) if &saved == expected => Ok(()),
        Ok(_) | Err(Errno::NODATA | Errno::RANGE) => Err(PublishError::Unavailable),
        Err(error) => Err(FsError::from(error).into()),
    }
}

fn require_empty(root: &OwnedFd) -> Result<(), FsError> {
    let mut dir = Dir::read_from(root)?;
    while let Some(entry) = dir.read() {
        if !matches!(entry?.file_name().to_bytes(), b"." | b"..") {
            return Err(FsError::Changed);
        }
    }
    Ok(())
}

fn clear_tree(root: &OwnedFd) -> Result<(), FsError> {
    let mut dirs = vec![(Dir::read_from(root)?, None::<CString>)];
    let mut remaining = CLEANUP_MAX_ENTRIES;
    while let Some((dir, _)) = dirs.last_mut() {
        let Some(entry) = dir.read() else {
            if let Some((_, Some(leaf))) = dirs.pop() {
                let (parent, _) = dirs.last().ok_or(FsError::Changed)?;
                fs::unlinkat(parent.fd()?, leaf.as_c_str(), AtFlags::REMOVEDIR)?;
            }
            continue;
        };
        let entry = entry?;
        let leaf = entry.file_name();
        if matches!(leaf.to_bytes(), b"." | b"..") {
            continue;
        }
        remaining = remaining.checked_sub(1).ok_or(FsError::Limit)?;
        if let Some(child) = clear_leaf(&*dir, leaf)? {
            if dirs.len() >= CLEANUP_MAX_DEPTH {
                return Err(FsError::Limit);
            }
            dirs.push((child, Some(leaf.to_owned())));
        }
    }
    Ok(())
}

fn clear_leaf(parent: &Dir, name: &CStr) -> Result<Option<Dir>, FsError> {
    let parent = parent.fd()?;
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let child = fs::openat2(parent, name, flags, Mode::empty(), CONTAINED)?;
    match FileType::from_raw_mode(fs::fstat(&child)?.st_mode) {
        FileType::Directory => Ok(Some(Dir::new(open_directory(parent, name)?)?)),
        FileType::RegularFile | FileType::Symlink => {
            fs::unlinkat(parent, name, AtFlags::empty())?;
            Ok(None)
        }
        _ => Err(FsError::Unsafe),
    }
}

fn open_directory(
    parent: impl std::os::fd::AsFd,
    path: impl rustix::path::Arg,
) -> Result<OwnedFd, Errno> {
    fs::openat2(parent, path, DIRECTORY, Mode::empty(), CONTAINED)
}

fn directory_path(dir: &impl AsRawFd) -> PathBuf {
    PathBuf::from(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        dir.as_raw_fd()
    ))
}
