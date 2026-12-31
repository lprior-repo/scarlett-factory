use std::fs::{self, File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::sandbox::compiler_image::make_removable;

const PREFIX: &str = ".scarlett-judge-";
const SUFFIX_LEN: usize = 16;
const MARKER: &str = ".scarlett-judge-owned";

pub(super) struct Build {
    dir: Option<TempDir>,
    path: PathBuf,
    _lease: File,
}

impl Build {
    pub(super) fn create(root: &Path) -> io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix(PREFIX)
            .rand_bytes(SUFFIX_LEN)
            .tempdir_in(root)?;
        let lease = File::open(dir.path())?;
        lease.try_lock()?;
        File::create_new(dir.path().join(MARKER))?;
        let path = dir.path().join("build");
        fs::create_dir(&path)?;
        Ok(Self {
            dir: Some(dir),
            path,
            _lease: lease,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn close(mut self) -> io::Result<()> {
        self.remove()
    }

    fn remove(&mut self) -> io::Result<()> {
        if let Some(dir) = self.dir.take() {
            make_removable(&self.path);
            dir.close()?;
        }
        Ok(())
    }
}

impl Drop for Build {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

pub(super) fn reclaim(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX))
            .is_some_and(|id| {
                id.len() == SUFFIX_LEN && id.bytes().all(|c| c.is_ascii_alphanumeric())
            })
            || !entry.file_type()?.is_dir()
        {
            continue;
        }
        let path = entry.path();
        let lease = match File::open(&path) {
            Ok(lease) => lease,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        match lease.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => continue,
            Err(TryLockError::Error(error)) => return Err(error),
        }
        match fs::symlink_metadata(path.join(MARKER)) {
            Ok(marker) if marker.is_file() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        make_removable(&path.join("build"));
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn readonly_build(root: &Path) -> io::Result<Build> {
        let build = Build::create(root)?;
        let target = build.path().join("target");
        fs::create_dir(&target)?;
        fs::write(target.join("artifact"), b"compiled")?;
        fs::set_permissions(target, fs::Permissions::from_mode(0o500))?;
        Ok(build)
    }

    #[test]
    fn dropping_or_finishing_a_job_releases_its_read_only_files() -> io::Result<()> {
        let root = TempDir::new()?;
        let interrupted = readonly_build(root.path())?;
        let finished = readonly_build(root.path())?;
        drop(interrupted);
        assert_eq!(
            fs::read(finished.path().join("target/artifact"))?,
            b"compiled"
        );
        finished.close()?;
        assert!(fs::read_dir(root.path())?.next().is_none());
        Ok(())
    }

    #[test]
    fn startup_reclaims_only_abandoned_owned_builds() -> io::Result<()> {
        let root = TempDir::new()?;
        let active = readonly_build(root.path())?;
        let mut lost = readonly_build(root.path())?;
        let orphan = lost
            .dir
            .take()
            .ok_or_else(|| io::Error::other("missing scratch"))?
            .keep();
        drop(lost);
        let unrelated = root.path().join(format!("{PREFIX}0123456789abcdef"));
        fs::create_dir(&unrelated)?;
        let external = TempDir::new()?;
        fs::write(external.path().join(MARKER), b"")?;
        symlink(
            external.path(),
            root.path().join(format!("{PREFIX}fedcba9876543210")),
        )?;
        reclaim(root.path())?;
        assert!(!orphan.try_exists()?);
        assert!(unrelated.is_dir());
        assert!(external.path().join(MARKER).is_file());
        assert_eq!(
            fs::read(active.path().join("target/artifact"))?,
            b"compiled"
        );
        Ok(())
    }
}
