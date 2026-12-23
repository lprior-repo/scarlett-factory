use std::fs::{self, File};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustix::fs::{self as rustix_fs, FileType, FlockOperation, Mode, OFlags, ResolveFlags};
use thiserror::Error;

const DIRECTORY_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);
const NO_SYMLINK_BENEATH: ResolveFlags = ResolveFlags::BENEATH.union(ResolveFlags::NO_SYMLINKS);
const CONTAINED_CHECKOUT: ResolveFlags = NO_SYMLINK_BENEATH.union(ResolveFlags::NO_XDEV);
const LOCK_DIRECTORY: &str = ".scarlett-fleet-workspace-fences";

#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("workspace path must be an absolute, normalized path")]
    InvalidPath,
    #[error("workspace path is not an existing directory: {0}")]
    NotDirectory(PathBuf),
    #[error("workspace path is not canonical or contains a symlink: {0}")]
    NonCanonical(PathBuf),
    #[error("checkout is not strictly contained in the configured workspace root")]
    OutsideRoot,
    #[error("workspace scope identifiers must be non-empty")]
    InvalidIdentity,
    #[error("workspace scopes overlap or duplicate a repository owner pair")]
    OverlappingScopes,
    #[error("writer identity does not match the selected workspace scope")]
    IdentityMismatch,
    #[error("reservation generation must be positive")]
    InvalidGeneration,
    #[error("workspace is already fenced by another writer")]
    Busy,
    #[error("workspace lock directory is unsafe")]
    UnsafeLockDirectory,
    #[error("workspace lock file is unsafe")]
    UnsafeLockFile,
    #[error("filesystem operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("workspace lock operation failed: {0}")]
    System(#[from] rustix::io::Errno),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriterIdentity {
    pub work_id: String,
    pub owner_id: String,
    pub repo_id: String,
    pub reservation_generation: i64,
    pub worker_id: Option<String>,
}

impl WriterIdentity {
    pub fn from_reservation(fence: &crate::pg::fleet::ReservationFence) -> Self {
        Self {
            work_id: fence.work_id.clone(),
            owner_id: fence.owner_id.clone(),
            repo_id: fence.repo_id.clone(),
            reservation_generation: fence.generation,
            worker_id: fence.worker_id.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct WorkspaceRoot {
    path: PathBuf,
    directory: Arc<File>,
}

impl PartialEq for WorkspaceRoot {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
    }
}

impl Eq for WorkspaceRoot {}

impl WorkspaceRoot {
    pub fn open(path: &Path) -> Result<Self, WorkspaceError> {
        let canonical = canonical_directory(path)?;
        let system_root = File::open("/")?;
        let relative = canonical
            .strip_prefix("/")
            .map_err(|_| WorkspaceError::InvalidPath)?;
        let directory = rustix_fs::openat2(
            &system_root,
            relative,
            DIRECTORY_FLAGS | OFlags::NOFOLLOW,
            Mode::empty(),
            NO_SYMLINK_BENEATH,
        )?;
        let metadata = fs::symlink_metadata(&canonical)?;
        let stat = rustix_fs::fstat(&directory)?;
        if metadata.dev() != stat.st_dev as u64 || metadata.ino() != stat.st_ino as u64 {
            return Err(WorkspaceError::NonCanonical(canonical));
        }
        Ok(Self {
            path: canonical,
            directory: Arc::new(File::from(directory)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn contains(&self, path: &Path) -> Result<bool, WorkspaceError> {
        let canonical = canonical_directory(path)?;
        Ok(canonical != self.path && canonical.starts_with(&self.path))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceScope {
    repo_id: String,
    owner_id: String,
    root: WorkspaceRoot,
}

impl WorkspaceScope {
    pub fn new(
        repo_id: impl Into<String>,
        owner_id: impl Into<String>,
        root: WorkspaceRoot,
    ) -> Result<Self, WorkspaceError> {
        let repo_id = repo_id.into();
        let owner_id = owner_id.into();
        if repo_id.trim().is_empty() || owner_id.trim().is_empty() {
            return Err(WorkspaceError::InvalidIdentity);
        }
        Ok(Self {
            repo_id,
            owner_id,
            root,
        })
    }

    pub fn repo_id(&self) -> &str {
        &self.repo_id
    }

    pub fn owner_id(&self) -> &str {
        &self.owner_id
    }

    pub fn root(&self) -> &WorkspaceRoot {
        &self.root
    }
}

#[derive(Clone, Debug)]
pub struct WorkspaceScopes {
    scopes: Vec<WorkspaceScope>,
}

impl PartialEq for WorkspaceScopes {
    fn eq(&self, other: &Self) -> bool {
        self.scopes == other.scopes
    }
}

impl Eq for WorkspaceScopes {}

impl WorkspaceScopes {
    pub fn new(scopes: Vec<WorkspaceScope>) -> Result<Self, WorkspaceError> {
        for (index, scope) in scopes.iter().enumerate() {
            if scopes[..index].iter().any(|previous| {
                (scope.repo_id == previous.repo_id && scope.owner_id == previous.owner_id)
                    || scope.root.path.starts_with(&previous.root.path)
                    || previous.root.path.starts_with(&scope.root.path)
            }) {
                return Err(WorkspaceError::OverlappingScopes);
            }
        }
        Ok(Self { scopes })
    }

    pub fn scopes(&self) -> &[WorkspaceScope] {
        &self.scopes
    }

    pub fn fence(
        &self,
        repo_id: &str,
        owner_id: &str,
        checkout: &Path,
        identity: WriterIdentity,
    ) -> Result<WorkspaceFence, WorkspaceError> {
        let scope = self
            .scopes
            .iter()
            .find(|scope| scope.repo_id == repo_id && scope.owner_id == owner_id)
            .ok_or(WorkspaceError::IdentityMismatch)?;
        if identity.repo_id != scope.repo_id || identity.owner_id != scope.owner_id {
            return Err(WorkspaceError::IdentityMismatch);
        }
        validate_writer_identity(&identity)?;
        let checkout = canonical_directory(checkout)?;
        if !path_is_contained(&scope.root.path, &checkout) {
            return Err(WorkspaceError::OutsideRoot);
        }
        let pinned_checkout = open_checkout(&scope.root, &checkout)?;
        let locks = acquire_path_locks(&checkout, &pinned_checkout, false)?;
        let fence = WorkspaceFence {
            checkout,
            identity: Some(identity),
            _locks: locks,
            pinned_checkout,
            read_only: false,
        };
        fence.verify_checkout_path()?;
        Ok(fence)
    }

    pub fn has_scope(&self, repo_id: &str, owner_id: &str) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope.repo_id == repo_id && scope.owner_id == owner_id)
    }

    pub fn fence_for_reservation(
        &self,
        repo_id: &str,
        workspace_owner_id: &str,
        checkout: &Path,
        reservation: &crate::pg::fleet::ReservationFence,
    ) -> Result<WorkspaceFence, WorkspaceError> {
        let identity = WriterIdentity::from_reservation(reservation);
        let scope = self
            .scopes
            .iter()
            .find(|scope| scope.repo_id == repo_id && scope.owner_id == workspace_owner_id)
            .ok_or(WorkspaceError::IdentityMismatch)?;
        if identity.repo_id != scope.repo_id || reservation.reservation_id.trim().is_empty() {
            return Err(WorkspaceError::IdentityMismatch);
        }
        validate_writer_identity(&identity)?;
        let checkout = canonical_directory(checkout)?;
        if !path_is_contained(&scope.root.path, &checkout) {
            return Err(WorkspaceError::OutsideRoot);
        }
        let pinned_checkout = open_checkout(&scope.root, &checkout)?;
        let locks = acquire_path_locks(&checkout, &pinned_checkout, false)?;
        let fence = WorkspaceFence {
            checkout,
            identity: Some(identity),
            _locks: locks,
            pinned_checkout,
            read_only: false,
        };
        fence.verify_checkout_path()?;
        Ok(fence)
    }

    pub fn fence_read_only(
        &self,
        repo_id: &str,
        owner_id: &str,
        checkout: &Path,
    ) -> Result<WorkspaceFence, WorkspaceError> {
        let scope = self
            .scopes
            .iter()
            .find(|scope| scope.repo_id == repo_id && scope.owner_id == owner_id)
            .ok_or(WorkspaceError::IdentityMismatch)?;
        let checkout = canonical_directory(checkout)?;
        if !path_is_contained(&scope.root.path, &checkout) {
            return Err(WorkspaceError::OutsideRoot);
        }
        let pinned_checkout = open_checkout(&scope.root, &checkout)?;
        let locks = acquire_path_locks(&checkout, &pinned_checkout, true)?;
        let fence = WorkspaceFence {
            checkout,
            identity: None,
            _locks: locks,
            pinned_checkout,
            read_only: true,
        };
        fence.verify_checkout_path()?;
        Ok(fence)
    }
}

#[derive(Debug)]
pub struct WorkspaceFence {
    checkout: PathBuf,
    identity: Option<WriterIdentity>,
    _locks: Vec<File>,
    pinned_checkout: File,
    read_only: bool,
}

impl WorkspaceFence {
    pub fn checkout(&self) -> &Path {
        &self.checkout
    }

    pub fn identity(&self) -> Option<&WriterIdentity> {
        self.identity.as_ref()
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn writer_checkout_directory(&self) -> Option<&File> {
        (!self.read_only).then_some(&self.pinned_checkout)
    }

    pub fn verify_checkout_path(&self) -> Result<(), WorkspaceError> {
        let metadata = fs::symlink_metadata(&self.checkout)?;
        let pinned = rustix_fs::fstat(self.pinned_checkout.as_fd())?;
        if !metadata.is_dir()
            || metadata.file_type().is_symlink()
            || metadata.dev() != pinned.st_dev as u64
            || metadata.ino() != pinned.st_ino as u64
        {
            return Err(WorkspaceError::NonCanonical(self.checkout.clone()));
        }
        Ok(())
    }

    pub fn review_checkout_directory(&self) -> Option<&File> {
        self.read_only.then_some(&self.pinned_checkout)
    }
}

fn validate_writer_identity(identity: &WriterIdentity) -> Result<(), WorkspaceError> {
    if identity.work_id.trim().is_empty()
        || identity.owner_id.trim().is_empty()
        || identity.repo_id.trim().is_empty()
    {
        return Err(WorkspaceError::InvalidIdentity);
    }
    if identity.reservation_generation <= 0 {
        return Err(WorkspaceError::InvalidGeneration);
    }
    if identity
        .worker_id
        .as_ref()
        .is_some_and(|worker_id| worker_id.trim().is_empty())
    {
        return Err(WorkspaceError::InvalidIdentity);
    }
    Ok(())
}

fn path_is_contained(root: &Path, checkout: &Path) -> bool {
    checkout
        .strip_prefix(root)
        .is_ok_and(|relative| !relative.as_os_str().is_empty())
}

fn open_checkout(root: &WorkspaceRoot, checkout: &Path) -> Result<File, WorkspaceError> {
    let relative = checkout
        .strip_prefix(&root.path)
        .map_err(|_| WorkspaceError::OutsideRoot)?;
    let descriptor = rustix_fs::openat2(
        root.directory.as_fd(),
        relative,
        DIRECTORY_FLAGS | OFlags::NOFOLLOW,
        Mode::empty(),
        CONTAINED_CHECKOUT,
    )?;
    let metadata = fs::symlink_metadata(checkout)?;
    let stat = rustix_fs::fstat(&descriptor)?;
    if metadata.dev() != stat.st_dev as u64 || metadata.ino() != stat.st_ino as u64 {
        return Err(WorkspaceError::NonCanonical(checkout.to_owned()));
    }
    Ok(File::from(descriptor))
}
fn canonical_directory(path: &Path) -> Result<PathBuf, WorkspaceError> {
    if !is_absolute_normalized(path) {
        return Err(WorkspaceError::InvalidPath);
    }
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Err(WorkspaceError::NonCanonical(path.to_owned()));
    }
    if !metadata.is_dir() {
        return Err(WorkspaceError::NotDirectory(path.to_owned()));
    }
    let canonical = fs::canonicalize(path)?;
    if canonical != path {
        return Err(WorkspaceError::NonCanonical(path.to_owned()));
    }
    Ok(canonical)
}

fn is_absolute_normalized(path: &Path) -> bool {
    let bytes = path.as_os_str().as_bytes();
    if !bytes.starts_with(b"/") || bytes.len() == 1 {
        return false;
    }
    bytes[1..]
        .split(|byte| *byte == b'/')
        .all(|component| !component.is_empty() && component != b"." && component != b"..")
}
fn acquire_path_locks(
    path: &Path,
    checkout: &File,
    read_only: bool,
) -> Result<Vec<File>, WorkspaceError> {
    let directory = lock_directory()?;
    let components: Vec<PathBuf> = path
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(Path::to_owned)
        .collect();
    let mut locks = Vec::with_capacity(components.len() + 1);
    let last = components.len().saturating_sub(1);
    for (index, component) in components.iter().enumerate() {
        let exclusive = !read_only && index == last;
        let lock = open_lock(&directory, component)?;
        let operation = if exclusive {
            FlockOperation::NonBlockingLockExclusive
        } else {
            FlockOperation::NonBlockingLockShared
        };
        match rustix_fs::flock(lock.as_fd(), operation) {
            Ok(()) => locks.push(lock),
            Err(rustix::io::Errno::AGAIN) => return Err(WorkspaceError::Busy),
            Err(error) => return Err(WorkspaceError::System(error)),
        }
    }
    let stat = rustix_fs::fstat(checkout.as_fd())?;
    let inode_lock = open_inode_lock(&directory, stat.st_dev as u64, stat.st_ino as u64)?;
    let operation = if read_only {
        FlockOperation::NonBlockingLockShared
    } else {
        FlockOperation::NonBlockingLockExclusive
    };
    match rustix_fs::flock(inode_lock.as_fd(), operation) {
        Ok(()) => locks.push(inode_lock),
        Err(rustix::io::Errno::AGAIN) => return Err(WorkspaceError::Busy),
        Err(error) => return Err(WorkspaceError::System(error)),
    }
    Ok(locks)
}

fn lock_directory() -> Result<File, WorkspaceError> {
    let temp = rustix_fs::open("/tmp", DIRECTORY_FLAGS, Mode::empty())?;
    let directory_name = format!("{LOCK_DIRECTORY}-{}", rustix::process::geteuid().as_raw());
    match rustix_fs::mkdirat(
        &temp,
        directory_name.as_str(),
        Mode::from_bits_retain(0o700),
    ) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => (),
        Err(error) => return Err(WorkspaceError::System(error)),
    }
    let directory = rustix_fs::openat2(
        &temp,
        directory_name.as_str(),
        DIRECTORY_FLAGS | OFlags::NOFOLLOW,
        Mode::empty(),
        NO_SYMLINK_BENEATH,
    )?;
    let stat = rustix_fs::fstat(&directory)?;
    if stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_mode & 0o077 != 0
        || FileType::from_raw_mode(stat.st_mode) != FileType::Directory
    {
        return Err(WorkspaceError::UnsafeLockDirectory);
    }
    Ok(File::from(directory))
}

fn open_lock(directory: &File, path: &Path) -> Result<File, WorkspaceError> {
    let mut digest = blake3::Hasher::new();
    digest.update(b"scarlett-fleet-workspace-fence-v1\\0");
    digest.update(path.as_os_str().as_bytes());
    open_lock_digest(directory, digest)
}

fn open_inode_lock(directory: &File, device: u64, inode: u64) -> Result<File, WorkspaceError> {
    let mut digest = blake3::Hasher::new();
    digest.update(b"scarlett-fleet-workspace-inode-fence-v1\\0");
    digest.update(&device.to_le_bytes());
    digest.update(&inode.to_le_bytes());
    open_lock_digest(directory, digest)
}

fn open_lock_digest(directory: &File, digest: blake3::Hasher) -> Result<File, WorkspaceError> {
    let name = format!("{}.lock", digest.finalize().to_hex());
    let descriptor = rustix_fs::openat2(
        directory,
        name.as_str(),
        OFlags::RDWR.union(OFlags::CREATE).union(OFlags::CLOEXEC),
        Mode::from_bits_retain(0o600),
        NO_SYMLINK_BENEATH,
    )?;
    let stat = rustix_fs::fstat(&descriptor)?;
    if stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_mode & 0o077 != 0
        || FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
    {
        return Err(WorkspaceError::UnsafeLockFile);
    }
    Ok(File::from(descriptor))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn setup() -> (TempDir, WorkspaceRoot, WorkspaceScopes, PathBuf) {
        let temp = TempDir::new().expect("temporary directory");
        let root_path = temp.path().join("repo");
        let checkout = root_path.join("work");
        fs::create_dir_all(&checkout).expect("workspace directories");
        let root = WorkspaceRoot::open(&root_path).expect("canonical root");
        let scope = WorkspaceScope::new("repo-1", "owner-1", root.clone()).expect("scope");
        let scopes = WorkspaceScopes::new(vec![scope]).expect("scopes");
        (temp, root, scopes, checkout)
    }

    fn identity(work_id: &str) -> WriterIdentity {
        WriterIdentity {
            work_id: work_id.to_owned(),
            owner_id: "owner-1".to_owned(),
            repo_id: "repo-1".to_owned(),
            reservation_generation: 1,
            worker_id: Some(format!("worker-{work_id}")),
        }
    }

    #[test]
    fn rejects_symlink_roots_and_checkouts() {
        let (_temp, _root, scopes, checkout) = setup();
        let link = checkout.parent().expect("parent").join("alias");
        std::os::unix::fs::symlink(&checkout, &link).expect("symlink");
        assert!(matches!(
            WorkspaceRoot::open(&link),
            Err(WorkspaceError::NonCanonical(_))
        ));
        assert!(matches!(
            scopes.fence("repo-1", "owner-1", &link, identity("run")),
            Err(WorkspaceError::NonCanonical(_))
        ));
    }

    #[test]
    fn rejects_noncanonical_aliases_and_outside_paths() {
        let (_temp, root, scopes, checkout) = setup();
        let alias = checkout.parent().expect("parent").join("unused/../work");
        assert!(matches!(
            scopes.fence("repo-1", "owner-1", &alias, identity("run")),
            Err(WorkspaceError::InvalidPath)
        ));
        assert!(!root.contains(root.path()).expect("root containment"));
        assert!(matches!(
            scopes.fence("repo-1", "owner-1", root.path(), identity("run")),
            Err(WorkspaceError::OutsideRoot)
        ));
    }

    #[test]
    fn reservation_fences_preserve_repo_and_generation_validation() {
        let (_temp, _root, scopes, checkout) = setup();
        let mut reservation = crate::pg::fleet::ReservationFence {
            reservation_id: "reservation".to_owned(),
            generation: 1,
            owner_id: "work-owner".to_owned(),
            work_id: "work".to_owned(),
            repo_id: "repo-1".to_owned(),
            worker_id: Some("worker".to_owned()),
        };
        assert!(
            scopes
                .fence_for_reservation("repo-1", "owner-1", &checkout, &reservation)
                .is_ok()
        );
        reservation.repo_id = "other-repo".to_owned();
        assert!(matches!(
            scopes.fence_for_reservation("repo-1", "owner-1", &checkout, &reservation),
            Err(WorkspaceError::IdentityMismatch)
        ));
        reservation.repo_id = "repo-1".to_owned();
        reservation.generation = 0;
        assert!(matches!(
            scopes.fence_for_reservation("repo-1", "owner-1", &checkout, &reservation),
            Err(WorkspaceError::InvalidGeneration)
        ));
    }

    #[test]
    fn rejects_parent_child_configured_scopes_and_writer_overlap() {
        let temp = TempDir::new().expect("temporary directory");
        let parent = temp.path().join("parent");
        let child = parent.join("child");
        fs::create_dir_all(&child).expect("workspace directories");
        let parent_root = WorkspaceRoot::open(&parent).expect("parent root");
        let child_root = WorkspaceRoot::open(&child).expect("child root");
        let scopes = vec![
            WorkspaceScope::new("repo-a", "owner", parent_root).expect("parent scope"),
            WorkspaceScope::new("repo-b", "owner", child_root).expect("child scope"),
        ];
        assert!(matches!(
            WorkspaceScopes::new(scopes),
            Err(WorkspaceError::OverlappingScopes)
        ));

        let root = WorkspaceRoot::open(&parent).expect("root");
        let checkout = child.join("worker");
        fs::create_dir_all(&checkout).expect("nested checkout");
        let scopes = WorkspaceScopes::new(vec![
            WorkspaceScope::new("repo-a", "owner-1", root).expect("scope"),
        ])
        .expect("scopes");
        let parent_fence = scopes
            .fence(
                "repo-a",
                "owner-1",
                &child,
                WriterIdentity {
                    owner_id: "owner-1".to_owned(),
                    repo_id: "repo-a".to_owned(),
                    ..identity("parent")
                },
            )
            .expect("parent fence");
        assert!(matches!(
            scopes.fence(
                "repo-a",
                "owner-1",
                &checkout,
                WriterIdentity {
                    owner_id: "owner-1".to_owned(),
                    repo_id: "repo-a".to_owned(),
                    ..identity("child")
                }
            ),
            Err(WorkspaceError::Busy)
        ));
        drop(parent_fence);
        assert!(
            scopes
                .fence(
                    "repo-a",
                    "owner-1",
                    &checkout,
                    WriterIdentity {
                        owner_id: "owner-1".to_owned(),
                        repo_id: "repo-a".to_owned(),
                        ..identity("child")
                    }
                )
                .is_ok()
        );
    }

    #[test]
    fn renaming_checkout_does_not_redirect_pinned_directory() {
        let (_temp, _root, scopes, checkout) = setup();
        let parent = checkout.parent().expect("parent");
        let replacement = parent.join("replacement");
        let displaced = parent.join("displaced");
        fs::create_dir(&replacement).expect("replacement checkout");
        let fence = scopes
            .fence("repo-1", "owner-1", &checkout, identity("run"))
            .expect("fence");
        fs::rename(&checkout, &displaced).expect("move pinned directory");
        assert!(matches!(
            scopes.fence("repo-1", "owner-1", &displaced, identity("second-writer")),
            Err(WorkspaceError::Busy)
        ));
        fs::rename(&replacement, &checkout).expect("replace pathname");
        let pinned = fence
            .writer_checkout_directory()
            .expect("writer descriptor");
        let pinned_stat = rustix_fs::fstat(pinned.as_fd()).expect("pinned stat");
        let path_stat = fs::metadata(&checkout).expect("replacement stat");
        assert_ne!(pinned_stat.st_ino as u64, path_stat.ino());
    }

    #[test]
    fn reservation_owner_is_distinct_from_configured_workspace_owner() {
        let temp = TempDir::new().expect("temporary directory");
        let root_path = temp.path().join("repo");
        let first = root_path.join("work-a");
        let second = root_path.join("work-b");
        fs::create_dir_all(&first).expect("first workspace");
        fs::create_dir_all(&second).expect("second workspace");
        let root = WorkspaceRoot::open(&root_path).expect("canonical root");
        let scopes = WorkspaceScopes::new(vec![
            WorkspaceScope::new("repo-1", "configured-lane", root).expect("scope"),
        ])
        .expect("scopes");
        let first_reservation = crate::pg::fleet::ReservationFence {
            reservation_id: "reservation-a".to_owned(),
            generation: 1,
            owner_id: "work-owner-a".to_owned(),
            work_id: "work-a".to_owned(),
            repo_id: "repo-1".to_owned(),
            worker_id: Some("worker-a".to_owned()),
        };
        let second_reservation = crate::pg::fleet::ReservationFence {
            reservation_id: "reservation-b".to_owned(),
            generation: 1,
            owner_id: "work-owner-b".to_owned(),
            work_id: "work-b".to_owned(),
            repo_id: "repo-1".to_owned(),
            worker_id: Some("worker-b".to_owned()),
        };
        let first_fence = scopes
            .fence_for_reservation("repo-1", "configured-lane", &first, &first_reservation)
            .expect("first reservation fence");
        let second_fence = scopes
            .fence_for_reservation("repo-1", "configured-lane", &second, &second_reservation)
            .expect("disjoint reservation fence");
        assert_eq!(
            first_fence.identity(),
            Some(&WriterIdentity::from_reservation(&first_reservation))
        );
        assert_eq!(
            second_fence.identity(),
            Some(&WriterIdentity::from_reservation(&second_reservation))
        );
        assert!(
            scopes
                .fence_for_reservation("repo-1", "work-owner-a", &first, &first_reservation)
                .is_err()
        );
    }

    #[test]
    fn removed_worktrees_fail_closed() {
        let (_temp, _root, scopes, checkout) = setup();
        fs::remove_dir(&checkout).expect("remove checkout");
        assert!(matches!(
            scopes.fence("repo-1", "owner-1", &checkout, identity("run")),
            Err(WorkspaceError::Io(_)) | Err(WorkspaceError::System(_))
        ));
    }

    #[test]
    fn disjoint_writers_and_read_only_reviews_are_supported() {
        let (_temp, root, _scopes, first) = setup();
        let second = first.parent().expect("parent").join("other");
        fs::create_dir(&second).expect("second checkout");
        let scopes = WorkspaceScopes::new(vec![
            WorkspaceScope::new("repo-1", "owner-1", root).expect("scope"),
        ])
        .expect("scopes");
        let first_writer = scopes
            .fence("repo-1", "owner-1", &first, identity("one"))
            .expect("first writer");
        let second_writer = scopes
            .fence("repo-1", "owner-1", &second, identity("two"))
            .expect("disjoint writer");
        assert!(scopes.fence_read_only("repo-1", "owner-1", &first).is_err());
        drop(first_writer);
        drop(second_writer);
        let review_a = scopes
            .fence_read_only("repo-1", "owner-1", &first)
            .expect("read-only review");
        let review_b = scopes
            .fence_read_only("repo-1", "owner-1", &first)
            .expect("parallel review");
        assert!(review_a.is_read_only() && review_b.is_read_only());
        assert!(
            scopes
                .fence("repo-1", "owner-1", &first, identity("three"))
                .is_err()
        );
    }
}
