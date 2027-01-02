use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use rustix::fs::{FileType, Mode, OFlags, fstat, open, openat};
use rustix::io::Errno;

use crate::sandbox::{JobRequest, SandboxError, Toolchain};

const CP: &str = "/usr/bin/cp";

#[derive(Debug)]
pub(crate) struct PinnedToolchain {
    pub(crate) image_key: String,
    image: File,
    directory: File,
    stamp: String,
}

impl PinnedToolchain {
    pub(crate) fn try_clone_file(&self) -> io::Result<File> {
        self.directory.try_clone()
    }
}
const HASH_DEPTH_LIMIT: usize = 128;
const HASH_ENTRY_LIMIT: usize = 100_000;
const CACHE_COPY_LIMIT: u64 = 2_147_483_648;

#[derive(Clone, Debug)]
pub struct CompilerImageStore {
    root: PathBuf,
}

impl CompilerImageStore {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, SandboxError> {
        let root = root.into();
        if !root.is_absolute() {
            return Err(SandboxError::NotAbsolute { path: root });
        }
        ensure_private_dir(&root)?;
        let root = root
            .canonicalize()
            .map_err(|error| staging_error(&root, error))?;
        Ok(Self { root })
    }

    pub fn from_environment() -> Result<Self, SandboxError> {
        let root = std::env::var_os("SCARLETT_COMPILER_IMAGE_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let root = match root {
            Some(root) => root,
            None => Self::default_root()?,
        };
        Self::new(root)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn default_root() -> Result<PathBuf, SandboxError> {
        if let Some(path) = std::env::var_os("XDG_CACHE_HOME").filter(|value| !value.is_empty()) {
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return Err(SandboxError::NotAbsolute { path });
            }
            return Ok(path.join("scarlett/compiler-images"));
        }
        let home = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let base = match home {
            Some(path) if path.is_absolute() => path,
            _ => std::env::temp_dir(),
        };
        Ok(base.join(".cache/scarlett/compiler-images"))
    }

    #[cfg(test)]
    pub(crate) fn prepare_toolchain<F>(
        &self,
        toolchain: &Toolchain,
        stage: F,
    ) -> Result<(PathBuf, String), SandboxError>
    where
        F: FnOnce(&Path) -> Result<(), SandboxError>,
    {
        let (pinned, path) = self.prepare_toolchain_inner(toolchain, stage)?;
        Ok((path, pinned.image_key))
    }

    pub(crate) fn prepare_toolchain_pinned<F>(
        &self,
        toolchain: &Toolchain,
        stage: F,
    ) -> Result<PinnedToolchain, SandboxError>
    where
        F: FnOnce(&Path) -> Result<(), SandboxError>,
    {
        self.prepare_toolchain_inner(toolchain, stage)
            .map(|(pinned, _)| pinned)
    }

    fn prepare_toolchain_inner<F>(
        &self,
        toolchain: &Toolchain,
        stage: F,
    ) -> Result<(PinnedToolchain, PathBuf), SandboxError>
    where
        F: FnOnce(&Path) -> Result<(), SandboxError>,
    {
        let root = toolchain_root(toolchain)?;
        let root = root
            .canonicalize()
            .map_err(|error| staging_error(root, error))?;
        let images = self.root.join("images");
        ensure_private_dir(&images)?;
        let fingerprint_dir = images.join("fingerprints");
        ensure_private_dir(&fingerprint_dir)?;
        let (image_key, metadata_key) = toolchain_content_digest(&root, &fingerprint_dir)?;
        let image = images.join(&image_key);
        let staged_toolchain = image.join("toolchain");

        let _lock = lock_image(&images, &image_key)?;
        match fs::symlink_metadata(&image) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    return Err(reject_pin_failure(
                        &images,
                        &image,
                        corrupt("compiler image cache entry is not a directory"),
                    ));
                } else if toolchain_metadata_digest(&root).as_deref() != Some(metadata_key.as_str())
                {
                    return Err(SandboxError::Staging {
                        message: "Rust toolchain changed while its compiler image was selected"
                            .into(),
                    });
                } else {
                    return match pin_verified_toolchain(&images, &image, &image_key) {
                        Ok(pinned) => Ok((pinned, staged_toolchain)),
                        Err(failure) => Err(reject_pin_failure(&images, &image, failure)),
                    };
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(staging_error(&image, error)),
        }
        let staging = StagingDir::new(&images)?;
        let staged = staging.path().join("toolchain");
        let staged_result = stage(&staged)
            .and_then(|()| make_read_only(&staged))
            .and_then(|()| {
                if toolchain_metadata_digest(&root).as_deref() == Some(metadata_key.as_str()) {
                    Ok(())
                } else {
                    Err(SandboxError::Staging {
                        message: "Rust toolchain changed while compiler image was staged".into(),
                    })
                }
            })
            .and_then(|()| {
                if !usable_toolchain(&staged) {
                    return Err(SandboxError::Staging {
                        message: "staged Rust toolchain is incomplete".into(),
                    });
                }
                let stamp = tree_metadata_digest(&staged).ok_or_else(|| SandboxError::Staging {
                    message: "unable to validate staged Rust toolchain".into(),
                })?;
                let receipt_path = staging.path().join("integrity");
                fs::write(&receipt_path, format!("{image_key}\n{stamp}\n"))
                    .map_err(|error| staging_error(&receipt_path, error))
            });
        staged_result?;
        match fs::rename(staging.path(), &image) {
            Ok(()) => match pin_verified_toolchain(&images, &image, &image_key) {
                Ok(pinned) => Ok((pinned, staged_toolchain)),
                // The staged bytes may have been replaced before the handoff.
                Err(failure) => Err(reject_pin_failure(&images, &image, failure)),
            },
            Err(error) => Err(staging_error(&image, error)),
        }
    }

    pub(crate) fn verify_completed_toolchain(
        &self,
        pinned: &PinnedToolchain,
    ) -> Result<(), SandboxError> {
        let images = self.root.join("images");
        let image = images.join(&pinned.image_key);
        let mounted = pinned_toolchain_path(&pinned.directory);
        match tree_metadata_digest_from(&mounted) {
            Ok(stamp) if stamp == pinned.stamp => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(staging_error(&image, error)),
        }
        let quarantine_detail = match quarantine_pinned_image(&images, &image, pinned) {
            Ok(()) => String::new(),
            Err(error) => format!("; quarantine failed: {error}"),
        };
        Err(SandboxError::CompilerImageChanged { quarantine_detail })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn prepare_target(
        &self,
        worktree: &Path,
        cargo_directory: &Path,
        source_key: Option<&str>,
        vendor: Option<&Path>,
        image_key: &str,
        request: &JobRequest,
        private_target: &Path,
    ) -> Result<Option<TargetCache>, SandboxError> {
        let directory_key =
            cargo_directory
                .strip_prefix(worktree)
                .map_err(|_| SandboxError::PathEscape {
                    path: cargo_directory.to_path_buf(),
                })?;
        let Some(source_key) = source_key.map(str::to_owned).filter(|key| {
            tree_digest(worktree).as_deref() == Some(key.as_str())
                && tree_digest(cargo_directory).is_some()
        }) else {
            fs::create_dir_all(private_target)
                .map_err(|error| staging_error(private_target, error))?;
            return Ok(None);
        };
        let directory_key = directory_key.as_os_str().as_encoded_bytes();
        let vendor_key = match vendor {
            Some(path) if path.is_dir() => match tree_digest(path) {
                Some(key) => key,
                None => {
                    fs::create_dir_all(private_target)
                        .map_err(|error| staging_error(private_target, error))?;
                    return Ok(None);
                }
            },
            _ => String::from("no-vendor"),
        };
        let request_key = match request {
            JobRequest::CargoCheck { package } => format!("check\0{package}"),
            JobRequest::CargoTest { package, filter } => {
                format!("test\0{package}\0{}", filter.as_deref().unwrap_or(""))
            }
            JobRequest::CargoFmt | JobRequest::Probe(_) | JobRequest::ExactCargoTest { .. } | JobRequest::CargoBenchmark { .. } => {
                fs::create_dir_all(private_target)
                    .map_err(|error| staging_error(private_target, error))?;
                return Ok(None);
            }
        };
        let mut key_input = Vec::with_capacity(
            vendor_key.len() + request_key.len() + image_key.len() + directory_key.len() + 112,
        );
        append_field(&mut key_input, b"factory-sandbox-target-v2");
        append_field(&mut key_input, directory_key);
        append_field(&mut key_input, image_key.as_bytes());
        append_field(&mut key_input, source_key.as_bytes());
        append_field(&mut key_input, vendor_key.as_bytes());
        append_field(&mut key_input, request_key.as_bytes());
        let target_key = digest_bytes(&key_input).ok_or_else(|| SandboxError::Staging {
            message: "unable to fingerprint the Cargo target cache key".into(),
        })?;
        let targets = self.root.join("targets");
        ensure_private_dir(&targets)?;
        let cached = targets.join(&target_key);
        let lock_path = targets.join(format!("{target_key}.lock"));
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|error| staging_error(&lock_path, error))?;
        // The kernel releases the producer's lock even if its process dies.
        // Wait asynchronously for its immutable output, then fall back to a
        // private, non-publishing build if locality would cost too much time.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut delay = std::time::Duration::from_millis(5);
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) => {
                    if tokio::time::Instant::now() >= deadline {
                        fs::create_dir_all(private_target)
                            .map_err(|error| staging_error(private_target, error))?;
                        return Ok(None);
                    }
                    tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + delay))
                        .await;
                    delay = (delay * 2).min(std::time::Duration::from_millis(100));
                }
                Err(fs::TryLockError::Error(error)) => {
                    return Err(staging_error(&lock_path, error));
                }
            }
        }
        let metadata = match fs::symlink_metadata(&cached) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(staging_error(&cached, error)),
        };
        let lock = Some(lock);

        let mut session = TargetCache {
            target: private_target.to_path_buf(),
            cached,
            lock,
            publish: true,
            worktree: worktree.to_path_buf(),
            vendor: vendor.map(Path::to_path_buf),
            source_key,
            vendor_key,
        };
        if let Some(metadata) = metadata {
            if private_target
                .try_exists()
                .map_err(|e| staging_error(private_target, e))?
            {
                return Err(SandboxError::Staging {
                    message: "target snapshot destination already exists".into(),
                });
            }
            let payload = session.cached.join("target");
            let stamp = session.cached.join("integrity");
            let verified = metadata.is_dir()
                && fs::symlink_metadata(&payload).is_ok_and(|m| m.is_dir())
                && fs::symlink_metadata(&stamp).is_ok_and(|m| m.is_file() && m.len() == 64)
                && tree_size(&payload).is_some_and(|size| size <= CACHE_COPY_LIMIT)
                && copy_on_write(&payload, private_target).is_ok()
                && target_digest(private_target).is_some_and(|digest| {
                    fs::read_to_string(&stamp).is_ok_and(|expected| digest == expected)
                });
            if verified {
                // A hit is a private snapshot, not another producer.
                session.publish = false;
                drop(session.lock.take());
            } else {
                if private_target
                    .try_exists()
                    .map_err(|e| staging_error(private_target, e))?
                {
                    fs::remove_dir_all(private_target)
                        .map_err(|e| staging_error(private_target, e))?;
                }
                let quarantine = tempfile::Builder::new()
                    .prefix("quarantine-")
                    .tempdir_in(&targets)
                    .map_err(|e| staging_error(&targets, e))?;
                fs::rename(&session.cached, quarantine.path().join(&target_key))
                    .map_err(|e| staging_error(&session.cached, e))?;
                let _ = quarantine.keep();
            }
        }
        if !private_target.is_dir() {
            fs::create_dir_all(private_target)
                .map_err(|error| staging_error(private_target, error))?;
        }
        Ok(Some(session))
    }
}

pub(crate) struct TargetCache {
    target: PathBuf,
    cached: PathBuf,
    lock: Option<File>,
    publish: bool,
    worktree: PathBuf,
    vendor: Option<PathBuf>,
    source_key: String,
    vendor_key: String,
}

impl TargetCache {
    pub(crate) fn publish(mut self, succeeded: bool) {
        if !succeeded || !self.publish || self.lock.is_none() {
            return;
        }
        if tree_digest(&self.worktree).as_deref() != Some(self.source_key.as_str()) {
            return;
        }
        let current_vendor = match &self.vendor {
            Some(path) if path.is_dir() => tree_digest(path),
            _ => Some(String::from("no-vendor")),
        };
        if current_vendor.as_deref() != Some(self.vendor_key.as_str())
            || tree_size(&self.target).is_none_or(|size| size > CACHE_COPY_LIMIT)
        {
            return;
        }
        let Some(parent) = self.cached.parent() else {
            return;
        };
        if !matches!(self.cached.try_exists(), Ok(false)) {
            return;
        }
        let staging = match tempfile::Builder::new()
            .prefix("target-cache-")
            .tempdir_in(parent)
        {
            Ok(staging) => staging,
            Err(_) => return,
        };
        let staged_target = staging.path().join("target");
        if copy_on_write(&self.target, &staged_target).is_err() {
            return;
        }
        let Some(digest) = target_digest(&staged_target) else {
            return;
        };
        if fs::write(staging.path().join("integrity"), digest).is_err()
            || fs::rename(staging.path(), &self.cached).is_err()
        {
            return;
        }
        if let Some(lock) = self.lock.take() {
            let _ = lock.unlock();
        }
    }
}

impl Drop for TargetCache {
    fn drop(&mut self) {
        if let Some(lock) = self.lock.take() {
            let _ = lock.unlock();
        }
    }
}

pub(crate) fn toolchain_root(toolchain: &Toolchain) -> Result<&Path, SandboxError> {
    let rustc = &toolchain.rustc;
    if rustc.is_absolute()
        && rustc.ends_with("bin/rustc")
        && toolchain.cargo == rustc.with_file_name("cargo")
        && let Some(root) = rustc.ancestors().nth(2)
    {
        return Ok(root);
    }
    Err(SandboxError::Staging {
        message: "cargo and rustc must share an absolute toolchain bin directory".into(),
    })
}

fn current_uid() -> Option<u32> {
    fs::metadata("/proc/self")
        .ok()
        .map(|metadata| metadata.uid())
}

fn ensure_private_dir(path: &Path) -> Result<(), SandboxError> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(SandboxError::Staging {
                    message: format!(
                        "compiler cache path contains a symlink: {}",
                        current.display()
                    ),
                });
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err(SandboxError::Staging {
                    message: format!(
                        "compiler cache path component is not a directory: {}",
                        current.display()
                    ),
                });
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match fs::create_dir(&current) {
                    Ok(()) => {}
                    Err(create_error) if create_error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(create_error) => return Err(staging_error(&current, create_error)),
                }
                let metadata = fs::symlink_metadata(&current)
                    .map_err(|error| staging_error(&current, error))?;
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    return Err(SandboxError::Staging {
                        message: format!(
                            "compiler cache path changed during creation: {}",
                            current.display()
                        ),
                    });
                }
                fs::set_permissions(&current, fs::Permissions::from_mode(0o700))
                    .map_err(|error| staging_error(&current, error))?;
            }
            Err(error) => return Err(staging_error(&current, error)),
        }
    }
    let metadata = fs::symlink_metadata(path).map_err(|error| staging_error(path, error))?;
    if metadata.file_type().is_symlink()
        || !metadata.is_dir()
        || Some(metadata.uid()) != current_uid()
    {
        return Err(SandboxError::Staging {
            message: format!(
                "compiler cache path is not a directory owned by this user: {}",
                path.display()
            ),
        });
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|error| staging_error(path, error))
}

fn usable_toolchain(path: &Path) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()) {
        return false;
    }
    let Ok(root) = path.canonicalize() else {
        return false;
    };
    let executable_is_usable = |name: &str| {
        let entry = path.join(name);
        fs::metadata(&entry).is_ok_and(|metadata| {
            metadata.is_file()
                && metadata.mode() & 0o111 != 0
                && entry
                    .canonicalize()
                    .is_ok_and(|resolved| resolved.starts_with(&root))
        })
    };
    let executables_are_usable = ["bin/cargo", "bin/rustc", "bin/rustdoc"]
        .into_iter()
        .all(executable_is_usable)
        && ["bin/cargo-fmt", "bin/rustfmt"].into_iter().all(|name| {
            fs::symlink_metadata(path.join(name)).is_err() || executable_is_usable(name)
        });
    let rustlib = path.join("lib/rustlib");
    executables_are_usable
        && fs::metadata(&rustlib).is_ok_and(|metadata| metadata.is_dir())
        && rustlib
            .canonicalize()
            .is_ok_and(|resolved| resolved.starts_with(&root))
}

fn make_read_only(path: &Path) -> Result<(), SandboxError> {
    let metadata = fs::symlink_metadata(path).map_err(|error| staging_error(path, error))?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if metadata.is_dir() {
        let entries = fs::read_dir(path).map_err(|error| staging_error(path, error))?;
        for entry in entries {
            let entry = entry.map_err(|error| staging_error(path, error))?;
            make_read_only(&entry.path())?;
        }
    }
    let mode = metadata.permissions().mode() & !0o222;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| staging_error(path, error))
}

/// A staging directory under the image store that is deleted when dropped,
/// even after `make_read_only` stripped write access from its tree.
struct StagingDir(tempfile::TempDir);

impl StagingDir {
    fn new(images: &Path) -> Result<Self, SandboxError> {
        tempfile::Builder::new()
            .prefix("compiler-image-")
            .tempdir_in(images)
            .map(Self)
            .map_err(|error| staging_error(images, error))
    }

    fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        // Runs before the inner `TempDir` deletes the tree: entries of a
        // read-only directory cannot be unlinked, so every rejected staging
        // attempt would otherwise leak a full toolchain copy.
        make_removable(self.0.path());
    }
}

/// Restores owner access on every directory of a tree so it can be deleted.
/// Best effort: the tree is being discarded and the caller already reports why.
pub fn make_removable(path: &Path) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if !metadata.is_dir() {
        return;
    }
    let mode = metadata.permissions().mode() | 0o700;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        make_removable(&entry.path());
    }
}

pub(crate) fn snapshot_workspace(
    source: &Path,
    destination: &Path,
    limit: u64,
) -> Result<Option<String>, SandboxError> {
    snapshot_workspace_with_digest(source, destination, limit, tree_digest)
}

fn snapshot_workspace_with_digest(
    source: &Path,
    destination: &Path,
    limit: u64,
    digest: impl Fn(&Path) -> Option<String>,
) -> Result<Option<String>, SandboxError> {
    let root = source
        .canonicalize()
        .map_err(|error| staging_error(source, error))?;
    let before = digest(&root).ok_or_else(|| SandboxError::Staging {
        message: "workspace could not be hashed before its isolated snapshot was created".into(),
    })?;
    let root_metadata = fs::symlink_metadata(&root).map_err(|error| staging_error(&root, error))?;
    if !root_metadata.is_dir() {
        return Err(SandboxError::Staging {
            message: format!("workspace root is not a directory: {}", root.display()),
        });
    }
    fs::create_dir(destination).map_err(|error| staging_error(destination, error))?;
    let snapshot = (|| {
        let mut budget = CopyBudget {
            used: 0,
            entries: 1,
            limit,
        };
        copy_workspace_entries(&root, destination, &mut budget)?;
        fs::set_permissions(destination, root_metadata.permissions())
            .map_err(|error| staging_error(destination, error))?;
        let copied = digest(destination).ok_or_else(|| SandboxError::Staging {
            message: "workspace snapshot could not be hashed after copying".into(),
        })?;
        let source_after = digest(&root).ok_or_else(|| SandboxError::Staging {
            message: "workspace could not be re-hashed after its isolated snapshot was created"
                .into(),
        })?;
        if copied != before || source_after != before {
            return Err(SandboxError::Staging {
                message: "workspace changed while its isolated snapshot was created".into(),
            });
        }
        Ok(Some(copied))
    })();
    if snapshot.is_err() {
        make_removable(destination);
        let _ = fs::remove_dir_all(destination);
    }
    snapshot
}

fn copy_workspace_entries(
    root: &Path,
    destination: &Path,
    budget: &mut CopyBudget,
) -> Result<(), SandboxError> {
    let mut children: Vec<PathBuf> = fs::read_dir(root)
        .map_err(|error| staging_error(root, error))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()
        .map_err(|error| staging_error(root, error))?;
    children.sort_by(|left, right| left.file_name().cmp(&right.file_name()));
    for child in children {
        if matches!(
            child.file_name().and_then(|name| name.to_str()),
            Some(".git" | "target")
        ) {
            continue;
        }
        if let Some(name) = child.file_name() {
            copy_workspace_entry(root, &child, &destination.join(name), budget, 1)?;
        }
    }
    Ok(())
}

struct CopyBudget {
    used: u64,
    entries: usize,
    limit: u64,
}

fn copy_workspace_entry(
    root: &Path,
    source: &Path,
    destination: &Path,
    budget: &mut CopyBudget,
    depth: usize,
) -> Result<(), SandboxError> {
    validate_workspace_entry(root, source, budget, depth)?;
    #[expect(
        clippy::disallowed_methods,
        reason = "the sandbox stages files with reflink copies"
    )]
    let result = Command::new(CP)
        .arg("--archive")
        .arg("--reflink=auto")
        .arg("--no-target-directory")
        .arg("--")
        .arg(source)
        .arg(destination)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| staging_error(source, error))?;
    if result.success() {
        Ok(())
    } else {
        Err(SandboxError::Staging {
            message: format!("workspace entry could not be cloned: {}", source.display()),
        })
    }
}

fn validate_workspace_entry(
    root: &Path,
    source: &Path,
    budget: &mut CopyBudget,
    depth: usize,
) -> Result<(), SandboxError> {
    if depth > HASH_DEPTH_LIMIT {
        return Err(SandboxError::Staging {
            message: format!(
                "workspace snapshot exceeds depth limit at {}",
                source.display()
            ),
        });
    }
    budget.entries = budget
        .entries
        .checked_add(1)
        .ok_or_else(|| SandboxError::Staging {
            message: "workspace snapshot entry count overflow".into(),
        })?;
    if budget.entries > HASH_ENTRY_LIMIT {
        return Err(SandboxError::Staging {
            message: "workspace snapshot exceeds the entry limit".into(),
        });
    }
    let metadata = fs::symlink_metadata(source).map_err(|error| staging_error(source, error))?;
    let kind = metadata.file_type();
    if kind.is_symlink() {
        let target = fs::read_link(source).map_err(|error| staging_error(source, error))?;
        if target.is_absolute() {
            return Err(SandboxError::Staging {
                message: format!(
                    "absolute workspace symlink is not admitted: {}",
                    source.display()
                ),
            });
        }
        let resolved = source
            .canonicalize()
            .map_err(|error| staging_error(source, error))?;
        if !resolved.starts_with(root) {
            return Err(SandboxError::Staging {
                message: format!("workspace symlink escapes its root: {}", source.display()),
            });
        }
    } else if kind.is_dir() {
        let mut children: Vec<PathBuf> = fs::read_dir(source)
            .map_err(|error| staging_error(source, error))?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<_, _>>()
            .map_err(|error| staging_error(source, error))?;
        children.sort_by(|left, right| left.file_name().cmp(&right.file_name()));
        for child in children {
            let Some(name) = child.file_name() else {
                continue;
            };
            if depth == 0 && matches!(name.to_str(), Some(".git" | "target")) {
                continue;
            }
            validate_workspace_entry(root, &child, budget, depth + 1)?;
        }
    } else if kind.is_file() {
        budget.used =
            budget
                .used
                .checked_add(metadata.len())
                .ok_or_else(|| SandboxError::Staging {
                    message: "workspace snapshot size overflow".into(),
                })?;
        if budget.used > budget.limit {
            return Err(SandboxError::Staging {
                message: format!("workspace snapshot exceeds the {}-byte limit", budget.limit),
            });
        }
    } else {
        return Err(SandboxError::Staging {
            message: format!("unsupported file type in workspace: {}", source.display()),
        });
    }
    Ok(())
}

pub(crate) fn copy_on_write(source: &Path, destination: &Path) -> Result<(), SandboxError> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| staging_error(parent, error))?;
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "the sandbox stages files with reflink copies"
    )]
    let output = Command::new(CP)
        .arg("--archive")
        .arg("--reflink=auto")
        .arg("--")
        .arg(source)
        .arg(destination)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| staging_error(source, error))?;
    if output.success() {
        Ok(())
    } else {
        Err(SandboxError::Staging {
            message: format!("copy-on-write clone failed for {}", source.display()),
        })
    }
}

fn toolchain_metadata_digest(root: &Path) -> Option<String> {
    let canonical = root.canonicalize().ok()?;
    digest_with(|writer| {
        writer.write_all(b"scarlett-toolchain-metadata-v2")?;
        write_bytes(writer, canonical.as_os_str().as_encoded_bytes())?;
        let mut budget = HashBudget::default();
        write_tree(
            writer,
            &canonical,
            &canonical,
            0,
            &mut budget,
            false,
            None,
            false,
        )?;
        let bin = canonical.join("bin");
        for tool in ["cargo", "rustc", "rustdoc", "cargo-fmt", "rustfmt"] {
            let path = bin.join(tool);
            if matches!(tool, "cargo-fmt" | "rustfmt") && fs::symlink_metadata(&path).is_err() {
                continue;
            }
            let resolved = path.canonicalize()?;
            write_bytes(writer, tool.as_bytes())?;
            write_bytes(writer, resolved.as_os_str().as_encoded_bytes())?;
            if !resolved.starts_with(&canonical) {
                write_path_metadata(writer, &resolved)?;
            }
        }
        Ok(())
    })
}

fn toolchain_content_digest(
    root: &Path,
    fingerprint_dir: &Path,
) -> Result<(String, String), SandboxError> {
    let metadata_key = toolchain_metadata_digest(root).ok_or_else(|| SandboxError::Staging {
        message: "unable to fingerprint Rust toolchain metadata".into(),
    })?;
    let record = fingerprint_dir.join(format!("{metadata_key}.digest"));
    if let Ok(value) = fs::read_to_string(&record)
        && valid_digest(value.trim())
        && toolchain_metadata_digest(root).as_deref() == Some(metadata_key.as_str())
    {
        return Ok((value.trim().to_owned(), metadata_key));
    }

    let lock_path = fingerprint_dir.join(format!("{metadata_key}.lock"));
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
        .map_err(|error| staging_error(&lock_path, error))?;
    lock.lock()
        .map_err(|error| staging_error(&lock_path, error))?;
    if let Ok(value) = fs::read_to_string(&record)
        && valid_digest(value.trim())
        && toolchain_metadata_digest(root).as_deref() == Some(metadata_key.as_str())
    {
        return Ok((value.trim().to_owned(), metadata_key));
    }

    let content_key = digest_with(|writer| {
        let canonical = root.canonicalize()?;
        writer.write_all(b"scarlett-toolchain-content-v2")?;
        write_bytes(writer, canonical.as_os_str().as_encoded_bytes())?;
        let mut budget = HashBudget::default();
        write_tree(
            writer,
            &canonical,
            &canonical,
            0,
            &mut budget,
            true,
            Some(CACHE_COPY_LIMIT),
            false,
        )?;
        let bin = canonical.join("bin");
        for tool in ["cargo", "rustc", "rustdoc", "cargo-fmt", "rustfmt"] {
            let path = bin.join(tool);
            if matches!(tool, "cargo-fmt" | "rustfmt") && fs::symlink_metadata(&path).is_err() {
                continue;
            }
            let resolved = path.canonicalize()?;
            write_bytes(writer, tool.as_bytes())?;
            write_bytes(writer, resolved.as_os_str().as_encoded_bytes())?;
            if !resolved.starts_with(&canonical) {
                write_path_metadata(writer, &resolved)?;
                write_file_contents(writer, &resolved, &mut budget)?;
            }
        }
        Ok(())
    })
    .ok_or_else(|| SandboxError::Staging {
        message: "unable to hash Rust toolchain contents".into(),
    })?;
    if toolchain_metadata_digest(root).as_deref() != Some(metadata_key.as_str()) {
        return Err(SandboxError::Staging {
            message: "Rust toolchain changed while its contents were fingerprinted".into(),
        });
    }
    let temporary = tempfile::Builder::new()
        .prefix("toolchain-fingerprint-")
        .tempfile_in(fingerprint_dir)
        .map_err(|error| staging_error(fingerprint_dir, error))?;
    let mut temporary = temporary;
    temporary
        .write_all(content_key.as_bytes())
        .map_err(|error| staging_error(temporary.path(), error))?;
    temporary
        .persist(&record)
        .map_err(|error| staging_error(&record, error.error))?;
    Ok((content_key, metadata_key))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn lock_image(images: &Path, key: &str) -> Result<File, SandboxError> {
    let lock_path = images.join(format!("{key}.lock"));
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&lock_path)
        .map_err(|error| staging_error(&lock_path, error))?;
    lock.lock()
        .map_err(|error| staging_error(&lock_path, error))?;
    Ok(lock)
}

fn quarantine_pinned_image(
    images: &Path,
    image: &Path,
    pinned: &PinnedToolchain,
) -> Result<(), SandboxError> {
    let _lock = lock_image(images, &pinned.image_key)?;
    if same_directory(image, &pinned.image)?
        && same_directory(&image.join("toolchain"), &pinned.directory)?
    {
        quarantine_corrupt_image(images, image)?;
    }
    Ok(())
}

fn same_directory(path: &Path, pinned: &File) -> Result<bool, SandboxError> {
    let present = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(staging_error(path, error)),
    };
    let pinned = pinned
        .metadata()
        .map_err(|error| staging_error(path, error))?;
    Ok(present.is_dir() && present.dev() == pinned.dev() && present.ino() == pinned.ino())
}

fn pinned_toolchain_path(directory: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}/.", directory.as_raw_fd()))
}

fn quarantine_corrupt_image(images: &Path, image: &Path) -> Result<(), SandboxError> {
    let entry = image.file_name().ok_or_else(|| SandboxError::Staging {
        message: "compiler image cache entry is unnamed".into(),
    })?;
    let quarantine = tempfile::Builder::new()
        .prefix("quarantine-")
        .tempdir_in(images)
        .map_err(|error| staging_error(images, error))?;
    fs::rename(image, quarantine.path().join(entry))
        .map_err(|error| staging_error(image, error))?;
    let _ = quarantine.keep();
    Ok(())
}

/// Why a cached image could not be pinned.
#[derive(Debug)]
enum PinError {
    /// The cached bytes are provably damaged: a member is missing or
    /// replaced, or the receipt or tree stamp no longer matches.
    Corrupt(SandboxError),
    /// The check could not finish (descriptor exhaustion, device error, no
    /// procfs), so the image may still be intact.
    Unverified(SandboxError),
}

fn corrupt(message: &str) -> PinError {
    PinError::Corrupt(SandboxError::Staging {
        message: message.into(),
    })
}

/// Whether an I/O failure on a cached image member shows damage. Errors the
/// tree walker raises itself carry no errno (unsupported file type, size
/// limits, bytes changed while hashing) and are damage too; resource
/// exhaustion and device errors say nothing about the bytes.
fn proves_damage(error: &io::Error) -> bool {
    error.raw_os_error().is_none_or(|raw| {
        [
            Errno::NOENT,
            Errno::NOTDIR,
            Errno::LOOP,
            Errno::ACCESS,
            Errno::PERM,
            Errno::ISDIR,
        ]
        .contains(&Errno::from_raw_os_error(raw))
    })
}

fn pin_failure(path: &Path, error: io::Error) -> PinError {
    let damaged = proves_damage(&error);
    let error = staging_error(path, error);
    if damaged {
        PinError::Corrupt(error)
    } else {
        PinError::Unverified(error)
    }
}

/// Turns a failed pin into the grant's error. Only provable damage
/// quarantines the image as evidence; a check that could not finish leaves a
/// possibly good image in place instead of forcing a full re-copy. A failed
/// quarantine never hides why the image was rejected.
fn reject_pin_failure(images: &Path, image: &Path, failure: PinError) -> SandboxError {
    match failure {
        PinError::Unverified(error) => error,
        PinError::Corrupt(error) => match quarantine_corrupt_image(images, image) {
            Ok(()) => error,
            Err(quarantine) => SandboxError::Staging {
                message: format!("{error}; quarantine failed: {quarantine}"),
            },
        },
    }
}

fn pin_verified_toolchain(
    images: &Path,
    image: &Path,
    expected_key: &str,
) -> Result<PinnedToolchain, PinError> {
    const RECEIPT_CORRUPT: &str = "compiler image integrity receipt is corrupt";
    let directory_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    // A failure on the image store itself says nothing about this image.
    let images_fd = open(images, directory_flags, Mode::empty())
        .map_err(|error| PinError::Unverified(staging_error(images, error.into())))?;
    let image_name = image.file_name().ok_or_else(|| {
        PinError::Unverified(SandboxError::Staging {
            message: "compiler image cache entry is unnamed".into(),
        })
    })?;
    let image_fd = openat(&images_fd, image_name, directory_flags, Mode::empty())
        .map_err(|error| pin_failure(image, error.into()))?;
    let toolchain_fd = openat(&image_fd, "toolchain", directory_flags, Mode::empty())
        .map_err(|error| pin_failure(image, error.into()))?;
    let receipt_path = image.join("integrity");
    let receipt_fd = openat(
        &image_fd,
        "integrity",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| pin_failure(&receipt_path, error.into()))?;
    let receipt_metadata =
        fstat(&receipt_fd).map_err(|error| pin_failure(&receipt_path, error.into()))?;
    if FileType::from_raw_mode(receipt_metadata.st_mode) != FileType::RegularFile
        || receipt_metadata.st_size < 0
        || receipt_metadata.st_size > 256
    {
        return Err(corrupt(RECEIPT_CORRUPT));
    }
    let receipt_file = File::from(receipt_fd);
    let mut value = String::new();
    receipt_file
        .take(257)
        .read_to_string(&mut value)
        .map_err(|error| pin_failure(&receipt_path, error))?;
    if value.len() > 256 {
        return Err(corrupt(RECEIPT_CORRUPT));
    }
    let mut lines = value.lines();
    let receipt_key = lines.next();
    let expected_stamp = lines.next();
    if receipt_key != Some(expected_key)
        || expected_stamp.is_none_or(|stamp| !valid_digest(stamp))
        || lines.next().is_some()
    {
        return Err(corrupt(RECEIPT_CORRUPT));
    }
    let toolchain = File::from(toolchain_fd);
    let toolchain_directory = image.join("toolchain");
    let toolchain_metadata =
        fstat(&toolchain).map_err(|error| pin_failure(&toolchain_directory, error.into()))?;
    if FileType::from_raw_mode(toolchain_metadata.st_mode) != FileType::Directory {
        return Err(corrupt("compiler image toolchain is not a directory"));
    }
    // The pinned directory is inspected through procfs; without it nothing
    // can be said about its bytes.
    let proc_fd = Path::new("/proc/self/fd");
    fs::metadata(proc_fd).map_err(|error| PinError::Unverified(staging_error(proc_fd, error)))?;
    let toolchain_path = pinned_toolchain_path(&toolchain);
    if !usable_toolchain(&toolchain_path) {
        return Err(corrupt("cached Rust toolchain is incomplete"));
    }
    let actual_stamp = tree_metadata_digest_from(&toolchain_path)
        .map_err(|error| pin_failure(&toolchain_directory, error))?;
    if Some(actual_stamp.as_str()) != expected_stamp {
        return Err(corrupt(
            "cached Rust toolchain contents changed after staging",
        ));
    }
    Ok(PinnedToolchain {
        image_key: expected_key.to_owned(),
        image: File::from(image_fd),
        directory: toolchain,
        stamp: actual_stamp,
    })
}

fn tree_metadata_digest(root: &Path) -> Option<String> {
    let canonical = root.canonicalize().ok()?;
    tree_metadata_digest_from(&canonical).ok()
}

/// Metadata stamp of a tree; the error says why it could not be computed.
fn tree_metadata_digest_from(root: &Path) -> io::Result<String> {
    digest_try(|writer| {
        writer.write_all(b"scarlett-toolchain-cache-v1")?;
        let mut budget = HashBudget::default();
        write_tree(writer, root, root, 0, &mut budget, false, None, false)
    })
}

fn write_path_metadata(writer: &mut (impl Write + ?Sized), path: &Path) -> io::Result<()> {
    let metadata = fs::metadata(path)?;
    writer.write_all(&metadata.mode().to_le_bytes())?;
    writer.write_all(&metadata.len().to_le_bytes())?;
    writer.write_all(&metadata.dev().to_le_bytes())?;
    writer.write_all(&metadata.ino().to_le_bytes())?;
    writer.write_all(&metadata.mtime().to_le_bytes())?;
    writer.write_all(&metadata.mtime_nsec().to_le_bytes())?;
    writer.write_all(&metadata.ctime().to_le_bytes())?;
    writer.write_all(&metadata.ctime_nsec().to_le_bytes())
}

fn write_file_contents(
    writer: &mut (impl Write + ?Sized),
    path: &Path,
    budget: &mut HashBudget,
) -> io::Result<()> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(io::Error::other("toolchain executable is not a file"));
    }
    budget.bytes = budget
        .bytes
        .checked_add(metadata.len())
        .ok_or_else(|| io::Error::other("toolchain byte count overflow"))?;
    let mut file = File::open(path)?;
    let mut remaining = metadata.len();
    let mut buffer = [0_u8; 16 * 1024];
    while remaining > 0 {
        let limit =
            usize::try_from(remaining.min(buffer.len() as u64)).map_err(io::Error::other)?;
        let count = file.read(&mut buffer[..limit])?;
        if count == 0 {
            return Err(io::Error::other("file changed while fingerprinting"));
        }
        writer.write_all(&buffer[..count])?;
        remaining -= count as u64;
    }
    Ok(())
}

fn tree_digest(root: &Path) -> Option<String> {
    content_digest(root, true)
}

fn target_digest(root: &Path) -> Option<String> {
    content_digest(root, false)
}

fn content_digest(root: &Path, skip_generated: bool) -> Option<String> {
    let canonical = root.canonicalize().ok()?;
    digest_with(|writer| {
        let mut budget = HashBudget::default();
        write_tree(
            writer,
            &canonical,
            &canonical,
            0,
            &mut budget,
            true,
            Some(CACHE_COPY_LIMIT),
            skip_generated,
        )
    })
}

#[derive(Default)]
struct HashBudget {
    bytes: u64,
    entries: usize,
}

#[allow(clippy::too_many_arguments)]
fn write_tree(
    writer: &mut (impl Write + ?Sized),
    root: &Path,
    path: &Path,
    depth: usize,
    budget: &mut HashBudget,
    contents: bool,
    byte_limit: Option<u64>,
    skip_root_generated: bool,
) -> io::Result<()> {
    if depth > HASH_DEPTH_LIMIT {
        return Err(io::Error::other("tree depth limit"));
    }
    budget.entries = budget
        .entries
        .checked_add(1)
        .ok_or_else(|| io::Error::other("tree entry count overflow"))?;
    if budget.entries > HASH_ENTRY_LIMIT {
        return Err(io::Error::other("tree entry limit"));
    }
    let metadata = fs::symlink_metadata(path)?;
    let relative = path.strip_prefix(root).map_err(io::Error::other)?;
    write_bytes(writer, relative.as_os_str().as_encoded_bytes())?;
    writer.write_all(&metadata.mode().to_le_bytes())?;
    if metadata.file_type().is_symlink() {
        let canonical_root = root.canonicalize()?;
        if !skip_root_generated
            && !path
                .canonicalize()
                .is_ok_and(|resolved| resolved.starts_with(&canonical_root))
        {
            return Err(io::Error::other("toolchain symlink escapes its root"));
        }
        writer.write_all(b"L")?;
        write_bytes(writer, fs::read_link(path)?.as_os_str().as_encoded_bytes())?;
    } else if metadata.is_dir() {
        writer.write_all(b"D")?;
        let mut children: Vec<PathBuf> = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<Result<_, _>>()?;
        children.sort_by(|left, right| left.file_name().cmp(&right.file_name()));
        for child in children {
            let name = child.file_name();
            if skip_root_generated
                && depth == 0
                && matches!(name.and_then(|name| name.to_str()), Some(".git" | "target"))
            {
                continue;
            }
            write_tree(
                writer,
                root,
                &child,
                depth + 1,
                budget,
                contents,
                byte_limit,
                skip_root_generated,
            )?;
        }
    } else if metadata.is_file() {
        writer.write_all(b"F")?;
        writer.write_all(&metadata.len().to_le_bytes())?;
        budget.bytes = budget
            .bytes
            .checked_add(metadata.len())
            .ok_or_else(|| io::Error::other("tree byte count overflow"))?;
        if contents && byte_limit.is_some_and(|limit| budget.bytes > limit) {
            return Err(io::Error::other("tree byte limit"));
        }
        if contents {
            let mut file = File::open(path)?;
            let mut remaining = metadata.len();
            let mut buffer = [0_u8; 16 * 1024];
            while remaining > 0 {
                let limit = usize::try_from(remaining.min(buffer.len() as u64))
                    .map_err(io::Error::other)?;
                let count = file.read(&mut buffer[..limit])?;
                if count == 0 {
                    return Err(io::Error::other("file changed while fingerprinting"));
                }
                writer.write_all(&buffer[..count])?;
                remaining -= count as u64;
            }
        } else {
            writer.write_all(&metadata.dev().to_le_bytes())?;
            writer.write_all(&metadata.ino().to_le_bytes())?;
            writer.write_all(&metadata.mtime().to_le_bytes())?;
            writer.write_all(&metadata.mtime_nsec().to_le_bytes())?;
            writer.write_all(&metadata.ctime().to_le_bytes())?;
            writer.write_all(&metadata.ctime_nsec().to_le_bytes())?;
        }
    } else {
        return Err(io::Error::other("unsupported file type in compiler input"));
    }
    Ok(())
}

fn digest_bytes(bytes: &[u8]) -> Option<String> {
    digest_with(|writer| writer.write_all(bytes))
}

fn digest_with(write_input: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> Option<String> {
    digest_try(write_input).ok()
}

fn digest_try(write_input: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> io::Result<String> {
    let mut writer = Blake3Writer(blake3::Hasher::new());
    write_input(&mut writer)?;
    Ok(writer.0.finalize().to_hex().to_string())
}

struct Blake3Writer(blake3::Hasher);

impl Write for Blake3Writer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn write_bytes(writer: &mut (impl Write + ?Sized), bytes: &[u8]) -> io::Result<()> {
    let length = u64::try_from(bytes.len()).map_err(io::Error::other)?;
    writer.write_all(&length.to_le_bytes())?;
    writer.write_all(bytes)
}

fn append_field(destination: &mut Vec<u8>, bytes: &[u8]) {
    let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    destination.extend_from_slice(&length.to_le_bytes());
    destination.extend_from_slice(bytes);
}

fn tree_size(root: &Path) -> Option<u64> {
    let mut total = 0_u64;
    let mut pending = vec![(root.to_path_buf(), 0_usize)];
    let mut entries = 0_usize;
    while let Some((path, depth)) = pending.pop() {
        if depth > HASH_DEPTH_LIMIT {
            return None;
        }
        entries = entries.checked_add(1)?;
        if entries > HASH_ENTRY_LIMIT {
            return None;
        }
        let metadata = fs::symlink_metadata(&path).ok()?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            for entry in fs::read_dir(&path).ok()? {
                pending.push((entry.ok()?.path(), depth + 1));
            }
        } else if metadata.is_file() {
            total = total.checked_add(metadata.len())?;
            if total > CACHE_COPY_LIMIT {
                return Some(total);
            }
        } else {
            return None;
        }
    }
    Some(total)
}

fn staging_error(path: &Path, error: io::Error) -> SandboxError {
    SandboxError::Staging {
        message: format!("staging {}: {error}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::{CompilerImageStore, copy_on_write, make_removable, tree_digest};

    struct RemovableTempDir(tempfile::TempDir);

    impl RemovableTempDir {
        fn new() -> std::io::Result<Self> {
            tempfile::tempdir().map(Self)
        }

        fn path(&self) -> &Path {
            self.0.path()
        }
    }

    impl Drop for RemovableTempDir {
        fn drop(&mut self) {
            make_removable(self.0.path());
        }
    }

    #[tokio::test]
    async fn target_cache_only_reuses_verified_successful_builds() -> Result<(), Box<dyn Error>> {
        let worktree = tempfile::tempdir()?;
        let cache = tempfile::tempdir()?;
        let private = tempfile::tempdir()?;
        fs::write(
            worktree.path().join("Cargo.toml"),
            "[package]\nname='tiny'\n",
        )?;
        fs::write(worktree.path().join("Cargo.lock"), "version = 4\n")?;
        let key = tree_digest(worktree.path()).ok_or("missing workspace fingerprint")?;
        let store = CompilerImageStore::new(cache.path())?;
        let request = crate::sandbox::JobRequest::CargoCheck {
            package: String::from("tiny"),
        };
        let failed_target = private.path().join("failed");
        let failed = store
            .prepare_target(
                worktree.path(),
                worktree.path(),
                Some(&key),
                None,
                "toolchain",
                &request,
                &failed_target,
            )
            .await?
            .ok_or("target caching unexpectedly disabled")?;
        fs::write(failed_target.join("untrusted"), b"failed build output")?;
        failed.publish(false);

        let verified_target = private.path().join("verified");
        let verified = store
            .prepare_target(
                worktree.path(),
                worktree.path(),
                Some(&key),
                None,
                "toolchain",
                &request,
                &verified_target,
            )
            .await?
            .ok_or("target caching unexpectedly disabled")?;
        assert!(!verified_target.join("untrusted").exists());
        fs::write(verified_target.join("verified"), b"successful build output")?;
        verified.publish(true);

        let reused_target = private.path().join("reused");
        let reused = store
            .prepare_target(
                worktree.path(),
                worktree.path(),
                Some(&key),
                None,
                "toolchain",
                &request,
                &reused_target,
            )
            .await?
            .ok_or("target cache was not available")?;
        assert_eq!(
            fs::read(reused_target.join("verified"))?,
            b"successful build output"
        );
        // A failed or cancelled replacement must be disposable: mutating the
        // private target cannot corrupt the previously verified cache entry.
        fs::write(reused_target.join("verified"), b"failed replacement")?;
        fs::write(reused_target.join("untrusted"), b"cancelled output")?;
        reused.publish(false);

        let preserved_target = private.path().join("preserved");
        let preserved = store
            .prepare_target(
                worktree.path(),
                worktree.path(),
                Some(&key),
                None,
                "toolchain",
                &request,
                &preserved_target,
            )
            .await?
            .ok_or("target cache was not preserved after failed replacement")?;
        assert_eq!(
            fs::read(preserved_target.join("verified"))?,
            b"successful build output"
        );
        assert!(!preserved_target.join("untrusted").exists());
        let cached = preserved.cached.clone();
        preserved.publish(false);

        fs::write(cached.join("target/verified"), b"corrupted build output")?;
        let clean = private.path().join("clean");
        let replacement = store
            .prepare_target(
                worktree.path(),
                worktree.path(),
                Some(&key),
                None,
                "toolchain",
                &request,
                &clean,
            )
            .await?
            .ok_or("cache recovery disabled")?;
        assert!(!clean.join("verified").exists());
        assert!(!cached.exists());
        let entry = cached.file_name().ok_or("missing target key")?;
        assert!(
            fs::read_dir(cache.path().join("targets"))?
                .flatten()
                .any(
                    |e| e.file_name().as_encoded_bytes().starts_with(b"quarantine-")
                        && e.path().join(entry).join("target/verified").is_file()
                )
        );
        replacement.publish(false);

        fs::write(
            worktree.path().join("Cargo.toml"),
            "[package]\nname='changed'\n",
        )?;
        let changed_target = private.path().join("changed");
        assert!(
            store
                .prepare_target(
                    worktree.path(),
                    worktree.path(),
                    Some(&key),
                    None,
                    "toolchain",
                    &request,
                    &changed_target,
                )
                .await?
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn cloned_target_is_private_from_its_cache_source() -> Result<(), Box<dyn Error>> {
        let source = tempfile::tempdir()?;
        let clone_parent = tempfile::tempdir()?;
        let cached = source.path().join("target");
        let private = clone_parent.path().join("target");
        fs::create_dir(&cached)?;
        fs::write(cached.join("artifact"), b"verified bytes")?;
        copy_on_write(&cached, &private)?;
        fs::write(private.join("artifact"), b"untrusted rewrite")?;
        assert_eq!(fs::read(cached.join("artifact"))?, b"verified bytes");
        Ok(())
    }

    #[test]
    fn fingerprint_tracks_file_contents_and_names() -> Result<(), Box<dyn Error>> {
        let tree = tempfile::tempdir()?;
        fs::write(tree.path().join("one.rs"), b"first")?;
        let first = tree_digest(tree.path()).ok_or("missing fingerprint")?;
        fs::write(tree.path().join("one.rs"), b"other")?;
        let changed = tree_digest(tree.path()).ok_or("missing changed fingerprint")?;
        assert_ne!(first, changed);
        fs::remove_file(tree.path().join("one.rs"))?;
        fs::write(tree.path().join("two.rs"), b"first")?;
        let renamed = tree_digest(tree.path()).ok_or("missing renamed fingerprint")?;
        assert_ne!(first, renamed);
        Ok(())
    }

    #[test]
    fn compiler_image_uses_current_toolchain_contents_for_identity() -> Result<(), Box<dyn Error>> {
        use crate::sandbox::Toolchain;
        use std::os::unix::fs::PermissionsExt;

        let source = tempfile::tempdir()?;
        let cache = RemovableTempDir::new()?;
        let bindir = source.path().join("bin");
        let rustlib = source.path().join("lib/rustlib");
        fs::create_dir_all(&bindir)?;
        fs::create_dir_all(&rustlib)?;
        for name in ["cargo", "rustc", "rustdoc"] {
            let executable = bindir.join(name);
            fs::write(&executable, b"fake tool")?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
        }
        fs::write(source.path().join("lib/librustc_driver-test.so"), b"driver")?;
        let toolchain = Toolchain {
            cargo: bindir.join("cargo"),
            rustc: bindir.join("rustc"),
        };
        let store = super::CompilerImageStore::new(cache.path())?;
        let (first, first_key) = store.prepare_toolchain(&toolchain, |destination| {
            fs::create_dir_all(destination.join("bin")).map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            fs::create_dir_all(destination.join("lib/rustlib")).map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            for name in ["cargo", "rustc", "rustdoc"] {
                let executable = destination.join("bin").join(name);
                fs::write(&executable, b"cached").map_err(|error| {
                    crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    }
                })?;
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).map_err(
                    |error| crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    },
                )?;
            }
            fs::write(destination.join("lib/rustlib/marker"), b"cached").map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            Ok(())
        })?;
        assert!(first.join("bin/rustc").is_file());
        let driver = source.path().join("lib/librustc_driver-test.so");
        let initial_length = fs::metadata(&driver)?.len();
        // Filesystem timestamps are coarse enough for a same-size rewrite to keep
        // the old stamp, which would pass for an unchanged toolchain.
        let modified = fs::metadata(&driver)?.modified()?;
        fs::write(&driver, b"change")?;
        fs::File::options()
            .write(true)
            .open(&driver)?
            .set_modified(modified + std::time::Duration::from_secs(1))?;
        assert_eq!(fs::metadata(&driver)?.len(), initial_length);
        fs::set_permissions(&first.join("bin/rustc"), fs::Permissions::from_mode(0o755))?;
        let (_, second_key) = store.prepare_toolchain(&toolchain, |destination| {
            fs::create_dir_all(destination.join("bin")).map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            fs::create_dir_all(destination.join("lib/rustlib")).map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            for name in ["cargo", "rustc", "rustdoc"] {
                let executable = destination.join("bin").join(name);
                fs::write(&executable, b"cached").map_err(|error| {
                    crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    }
                })?;
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).map_err(
                    |error| crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    },
                )?;
            }
            fs::write(destination.join("lib/rustlib/marker"), b"cached").map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            Ok(())
        })?;
        assert_ne!(first_key, second_key);
        Ok(())
    }

    #[test]
    fn pinned_image_with_changed_bytes_is_quarantined_and_restaged() -> Result<(), Box<dyn Error>> {
        use crate::sandbox::Toolchain;
        use std::os::unix::fs::PermissionsExt;

        let source = tempfile::tempdir()?;
        let cache = RemovableTempDir::new()?;
        let bindir = source.path().join("bin");
        let rustlib = source.path().join("lib/rustlib");
        fs::create_dir_all(&bindir)?;
        fs::create_dir_all(&rustlib)?;
        for name in ["cargo", "rustc", "rustdoc"] {
            let executable = bindir.join(name);
            fs::write(&executable, b"fake tool")?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
        }
        let toolchain = Toolchain {
            cargo: bindir.join("cargo"),
            rustc: bindir.join("rustc"),
        };
        let store = super::CompilerImageStore::new(cache.path())?;
        let stage = |contents: &'static [u8]| {
            move |destination: &Path| -> Result<(), crate::sandbox::SandboxError> {
                fs::create_dir_all(destination.join("bin")).map_err(|error| {
                    crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    }
                })?;
                fs::create_dir_all(destination.join("lib/rustlib")).map_err(|error| {
                    crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    }
                })?;
                for name in ["cargo", "rustc", "rustdoc"] {
                    let executable = destination.join("bin").join(name);
                    fs::write(&executable, contents).map_err(|error| {
                        crate::sandbox::SandboxError::Staging {
                            message: error.to_string(),
                        }
                    })?;
                    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).map_err(
                        |error| crate::sandbox::SandboxError::Staging {
                            message: error.to_string(),
                        },
                    )?;
                }
                fs::write(destination.join("lib/rustlib/marker"), contents).map_err(|error| {
                    crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    }
                })?;
                Ok(())
            }
        };

        let (image, key) = store.prepare_toolchain(&toolchain, stage(b"original"))?;
        assert_eq!(fs::read(image.join("bin/rustc"))?, b"original");

        // Mutable replacement after the pin: swap the pinned bytes without
        // updating the receipt.
        let pinned = image;
        fs::set_permissions(pinned.join("bin/rustc"), fs::Permissions::from_mode(0o644))?;
        fs::write(pinned.join("bin/rustc"), b"replaced")?;

        // A reader must never observe the mismatched bytes, and the corrupt
        // entry must be quarantined as evidence before a clean image lands.
        assert!(
            store
                .prepare_toolchain(&toolchain, |_| panic!("corrupt hit restaged"))
                .is_err()
        );
        assert!(!pinned.exists());
        let (fresh, fresh_key) = store.prepare_toolchain(&toolchain, stage(b"original"))?;
        assert_eq!(fresh_key, key);
        assert_eq!(fs::read(fresh.join("bin/rustc"))?, b"original");
        let mut quarantined = None;
        for evidence in fs::read_dir(cache.path().join("images"))?.flatten() {
            if !evidence
                .file_name()
                .as_encoded_bytes()
                .starts_with(b"quarantine-")
            {
                continue;
            }
            let candidate = evidence.path().join(&key).join("toolchain/bin/rustc");
            if candidate.is_file() {
                quarantined = Some(fs::read(candidate)?);
            }
        }
        assert_eq!(
            quarantined
                .as_deref()
                .ok_or("corrupt image was not quarantined")?,
            b"replaced"
        );
        assert!(
            cache
                .path()
                .join("images")
                .join(format!("{key}.lock"))
                .is_file()
        );

        // The rebuilt image keeps serving unchanged bytes on later pins.
        let (again, again_key) = store.prepare_toolchain(&toolchain, |_| {
            Err(crate::sandbox::SandboxError::Staging {
                message: "restaged image unexpectedly missed".into(),
            })
        })?;
        assert_eq!(again_key, key);
        assert_eq!(fs::read(again.join("bin/rustc"))?, b"original");

        // The active job must keep using this verified directory after its
        // cache pathname is replaced by a different tree.
        use std::os::fd::AsRawFd;
        let pinned = store.prepare_toolchain_pinned(&toolchain, |_| {
            Err(crate::sandbox::SandboxError::Staging {
                message: "restaged image unexpectedly missed".into(),
            })
        })?;
        let image = again.parent().ok_or("toolchain image path has no parent")?;
        let displaced = cache.path().join("images/displaced-image");
        fs::rename(image, &displaced)?;
        let replacement = image.join("toolchain/bin");
        fs::create_dir_all(&replacement)?;
        fs::write(replacement.join("rustc"), b"replacement compiler")?;
        let active_job_fd = pinned.try_clone_file()?;
        let pinned_path = PathBuf::from(format!("/proc/self/fd/{}/.", active_job_fd.as_raw_fd()));
        assert_eq!(fs::read(pinned_path.join("bin/rustc"))?, b"original");
        assert_eq!(
            fs::read(image.join("toolchain/bin/rustc"))?,
            b"replacement compiler"
        );
        Ok(())
    }

    #[test]
    fn corrupt_configured_compiler_image_is_rejected_before_execution() -> Result<(), Box<dyn Error>>
    {
        use crate::sandbox::Toolchain;
        use std::os::unix::fs::PermissionsExt;

        let source = tempfile::tempdir()?;
        let cache = RemovableTempDir::new()?;
        let bindir = source.path().join("bin");
        fs::create_dir_all(&bindir)?;
        fs::create_dir_all(source.path().join("lib/rustlib"))?;
        for name in ["cargo", "rustc", "rustdoc"] {
            let executable = bindir.join(name);
            fs::write(&executable, b"source tool")?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
        }
        let toolchain = Toolchain {
            cargo: bindir.join("cargo"),
            rustc: bindir.join("rustc"),
        };
        let store = super::CompilerImageStore::new(cache.path())?;
        let (image_toolchain, image_key) = store.prepare_toolchain(&toolchain, |destination| {
            fs::create_dir_all(destination.join("bin")).map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            fs::create_dir_all(destination.join("lib/rustlib")).map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            for name in ["cargo", "rustc", "rustdoc"] {
                let executable = destination.join("bin").join(name);
                fs::write(&executable, b"verified tool").map_err(|error| {
                    crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    }
                })?;
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).map_err(
                    |error| crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    },
                )?;
            }
            fs::write(destination.join("lib/rustlib/marker"), b"verified").map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            Ok(())
        })?;
        let image = image_toolchain.parent().ok_or("image path has no parent")?;
        fs::set_permissions(
            image_toolchain.join("bin/rustc"),
            fs::Permissions::from_mode(0o644),
        )?;
        fs::write(image_toolchain.join("bin/rustc"), b"corrupt tool")?;

        let starts = std::sync::atomic::AtomicUsize::new(0);
        let rejected = store.prepare_toolchain_pinned(&toolchain, |_| {
            starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        });
        assert!(matches!(
            rejected,
            Err(crate::sandbox::SandboxError::Staging { .. })
        ));
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(!image.exists());
        assert!(
            cache
                .path()
                .join("images")
                .join(format!("{image_key}.lock"))
                .is_file()
        );
        Ok(())
    }

    #[test]
    fn rejected_staging_is_deleted_although_its_tree_is_read_only() -> Result<(), Box<dyn Error>> {
        use crate::sandbox::{SandboxError, Toolchain};
        use std::os::unix::fs::PermissionsExt;

        fn staging(error: std::io::Error) -> SandboxError {
            SandboxError::Staging {
                message: error.to_string(),
            }
        }

        let source = tempfile::tempdir()?;
        let cache = RemovableTempDir::new()?;
        let bindir = source.path().join("bin");
        fs::create_dir_all(&bindir)?;
        fs::create_dir_all(source.path().join("lib/rustlib"))?;
        for name in ["cargo", "rustc", "rustdoc"] {
            let executable = bindir.join(name);
            fs::write(&executable, b"fake tool")?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
        }
        let toolchain = Toolchain {
            cargo: bindir.join("cargo"),
            rustc: bindir.join("rustc"),
        };
        let store = CompilerImageStore::new(cache.path())?;

        // The staged tree is made read-only before it is judged incomplete
        // (no rustdoc), so deleting it needs write access restored first.
        let rejected = store.prepare_toolchain(&toolchain, |destination| {
            fs::create_dir_all(destination.join("bin")).map_err(staging)?;
            fs::create_dir_all(destination.join("lib/rustlib/nested")).map_err(staging)?;
            for name in ["cargo", "rustc"] {
                let executable = destination.join("bin").join(name);
                fs::write(&executable, b"staged").map_err(staging)?;
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))
                    .map_err(staging)?;
            }
            fs::write(destination.join("lib/rustlib/nested/marker"), b"staged").map_err(staging)?;
            Ok(())
        });
        assert_eq!(
            rejected.err(),
            Some(SandboxError::Staging {
                message: "staged Rust toolchain is incomplete".into(),
            })
        );
        let leaked = fs::read_dir(cache.path().join("images"))?
            .flatten()
            .map(|entry| entry.file_name())
            .filter(|name| name.as_encoded_bytes().starts_with(b"compiler-image-"))
            .collect::<Vec<_>>();
        assert!(leaked.is_empty(), "rejected staging leaked {leaked:?}");
        Ok(())
    }

    #[test]
    fn pin_failure_is_corrupt_only_with_evidence_of_damage() {
        use super::{PinError, pin_failure};
        use rustix::io::Errno;

        let path = Path::new("/cache/images/key");
        for errno in [
            Errno::NOENT,
            Errno::NOTDIR,
            Errno::LOOP,
            Errno::ACCESS,
            Errno::PERM,
            Errno::ISDIR,
        ] {
            let failure = pin_failure(path, errno.into());
            assert!(
                matches!(failure, PinError::Corrupt(_)),
                "{errno:?}: {failure:?}"
            );
        }
        for errno in [
            Errno::MFILE,
            Errno::NFILE,
            Errno::NOMEM,
            Errno::IO,
            Errno::INTR,
        ] {
            let failure = pin_failure(path, errno.into());
            assert!(
                matches!(failure, PinError::Unverified(_)),
                "{errno:?}: {failure:?}"
            );
        }
        // The tree walker's own structural rejections carry no errno.
        let walker = std::io::Error::other("unsupported file type in compiler input");
        assert!(matches!(pin_failure(path, walker), PinError::Corrupt(_)));
    }

    #[test]
    fn only_corrupt_pin_failures_quarantine_and_the_cause_survives() -> Result<(), Box<dyn Error>> {
        use super::{PinError, reject_pin_failure};
        use crate::sandbox::SandboxError;

        let images = tempfile::tempdir()?;
        let image = images.path().join("key");
        fs::create_dir(&image)?;
        fs::write(image.join("marker"), b"good bytes")?;
        let cause = || SandboxError::Staging {
            message: "descriptor limit reached".into(),
        };
        let quarantined = || {
            fs::read_dir(images.path()).map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| {
                        entry
                            .file_name()
                            .as_encoded_bytes()
                            .starts_with(b"quarantine-")
                    })
                    .count()
            })
        };

        // A check that could not finish leaves the image where it is.
        assert_eq!(
            reject_pin_failure(images.path(), &image, PinError::Unverified(cause())),
            cause()
        );
        assert_eq!(fs::read(image.join("marker"))?, b"good bytes");
        assert_eq!(quarantined()?, 0);

        // Provable damage moves it aside as evidence and reports the cause.
        assert_eq!(
            reject_pin_failure(images.path(), &image, PinError::Corrupt(cause())),
            cause()
        );
        assert!(!image.exists());
        assert_eq!(quarantined()?, 1);

        // A quarantine that cannot run must not replace the cause.
        let SandboxError::Staging { message } =
            reject_pin_failure(images.path(), &image, PinError::Corrupt(cause()))
        else {
            return Err("quarantine failure changed the error kind".into());
        };
        assert!(message.contains("descriptor limit reached"), "{message}");
        Ok(())
    }

    #[test]
    fn unopenable_image_store_is_unverified_and_a_missing_receipt_is_corrupt()
    -> Result<(), Box<dyn Error>> {
        use super::{PinError, pin_verified_toolchain};

        let root = tempfile::tempdir()?;
        let images = root.path().join("images");
        let key = "0".repeat(64);
        let image = images.join(&key);

        // Nothing is known about an image whose store cannot be opened.
        let failure = pin_verified_toolchain(&images, &image, &key);
        assert!(
            matches!(failure, Err(PinError::Unverified(_))),
            "{failure:?}"
        );

        // An image that lost its receipt is damaged.
        fs::create_dir_all(image.join("toolchain"))?;
        let failure = pin_verified_toolchain(&images, &image, &key);
        assert!(matches!(failure, Err(PinError::Corrupt(_))), "{failure:?}");
        Ok(())
    }

    #[test]
    fn workspace_snapshot_isolated_and_omits_generated_tree() -> Result<(), Box<dyn Error>> {
        let source = tempfile::tempdir()?;
        let snapshot_parent = tempfile::tempdir()?;
        fs::create_dir(source.path().join("src"))?;
        fs::write(source.path().join("src/lib.rs"), b"source")?;
        fs::create_dir(source.path().join("target"))?;
        fs::write(source.path().join("target/stale"), b"must not copy")?;
        let snapshot = snapshot_parent.path().join("workspace");
        let source_digest = super::snapshot_workspace(source.path(), &snapshot, 1024)?;
        assert_eq!(source_digest, super::tree_digest(&snapshot));
        assert!(!snapshot.join("target").exists());
        fs::write(snapshot.join("src/lib.rs"), b"sandbox mutation")?;
        assert_eq!(fs::read(source.path().join("src/lib.rs"))?, b"source");
        Ok(())
    }

    #[test]
    fn workspace_snapshot_hash_failures_fail_closed_and_clean_incomplete_copy()
    -> Result<(), Box<dyn Error>> {
        use std::cell::Cell;

        let source = tempfile::tempdir()?;
        fs::write(source.path().join("input"), b"source")?;

        let before_failure = tempfile::tempdir()?;
        let before_destination = before_failure.path().join("workspace");
        let result =
            super::snapshot_workspace_with_digest(source.path(), &before_destination, 1024, |_| {
                None
            });
        assert!(result.is_err());
        assert!(!before_destination.exists());

        let after_copy_failure = tempfile::tempdir()?;
        let after_copy_destination = after_copy_failure.path().join("workspace");
        let calls = Cell::new(0);
        let result = super::snapshot_workspace_with_digest(
            source.path(),
            &after_copy_destination,
            1024,
            |path| {
                calls.set(calls.get() + 1);
                if calls.get() == 2 {
                    None
                } else {
                    super::tree_digest(path)
                }
            },
        );
        assert!(result.is_err());
        assert!(!after_copy_destination.exists());

        let after_source_failure = tempfile::tempdir()?;
        let after_source_destination = after_source_failure.path().join("workspace");
        let calls = Cell::new(0);
        let result = super::snapshot_workspace_with_digest(
            source.path(),
            &after_source_destination,
            1024,
            |path| {
                calls.set(calls.get() + 1);
                if calls.get() == 3 {
                    None
                } else {
                    super::tree_digest(path)
                }
            },
        );
        assert!(result.is_err());
        assert!(!after_source_destination.exists());

        let existing_parent = tempfile::tempdir()?;
        let existing_destination = existing_parent.path().join("workspace");
        fs::create_dir(&existing_destination)?;
        fs::write(existing_destination.join("owned"), b"keep")?;
        let result = super::snapshot_workspace_with_digest(
            source.path(),
            &existing_destination,
            1024,
            super::tree_digest,
        );
        assert!(result.is_err());
        assert_eq!(fs::read(existing_destination.join("owned"))?, b"keep");
        Ok(())
    }

    #[test]
    fn workspace_snapshot_rejects_source_changes_during_copy() -> Result<(), Box<dyn Error>> {
        use std::cell::Cell;

        let source = tempfile::tempdir()?;
        fs::write(source.path().join("input"), b"source")?;
        let parent = tempfile::tempdir()?;
        let destination = parent.path().join("workspace");
        let calls = Cell::new(0);
        let result =
            super::snapshot_workspace_with_digest(source.path(), &destination, 1024, |path| {
                calls.set(calls.get() + 1);
                if calls.get() == 2 {
                    let digest = super::tree_digest(path);
                    fs::write(source.path().join("input"), b"changed").ok()?;
                    digest
                } else {
                    super::tree_digest(path)
                }
            });
        assert!(result.is_err());
        assert!(!destination.exists());
        assert_eq!(fs::read(source.path().join("input"))?, b"changed");
        Ok(())
    }

    #[test]
    fn workspace_snapshot_rejects_a_mismatched_destination_digest() -> Result<(), Box<dyn Error>> {
        use std::cell::Cell;

        let source = tempfile::tempdir()?;
        fs::write(source.path().join("input"), b"source")?;
        let parent = tempfile::tempdir()?;
        let destination = parent.path().join("workspace");
        let calls = Cell::new(0);
        let result =
            super::snapshot_workspace_with_digest(source.path(), &destination, 1024, |path| {
                calls.set(calls.get() + 1);
                if calls.get() == 2 {
                    Some("different digest".into())
                } else {
                    super::tree_digest(path)
                }
            });
        assert!(result.is_err());
        assert!(!destination.exists());
        Ok(())
    }

    #[test]
    fn workspace_snapshot_hash_failure_cleans_read_only_copy_without_changing_source()
    -> Result<(), Box<dyn Error>> {
        use std::cell::Cell;
        use std::os::unix::fs::PermissionsExt;

        let source = RemovableTempDir::new()?;
        let source_file = source.path().join("input");
        fs::write(&source_file, b"source")?;
        fs::set_permissions(source.path(), fs::Permissions::from_mode(0o555))?;
        let parent = tempfile::tempdir()?;
        let destination = parent.path().join("workspace");
        let calls = Cell::new(0);
        let result =
            super::snapshot_workspace_with_digest(source.path(), &destination, 1024, |path| {
                calls.set(calls.get() + 1);
                if calls.get() == 3 {
                    None
                } else {
                    super::tree_digest(path)
                }
            });
        assert!(result.is_err());
        assert!(!destination.exists());
        assert_eq!(fs::read(source_file)?, b"source");
        fs::set_permissions(source.path(), fs::Permissions::from_mode(0o700))?;
        Ok(())
    }

    #[test]
    fn snapshot_preserves_nested_target_source_directory() -> Result<(), Box<dyn Error>> {
        let source = tempfile::tempdir()?;
        let snapshot_parent = tempfile::tempdir()?;
        fs::create_dir_all(source.path().join("crates/demo/target"))?;
        fs::write(
            source.path().join("crates/demo/target/config.rs"),
            b"source",
        )?;
        let snapshot = snapshot_parent.path().join("workspace");
        super::snapshot_workspace(source.path(), &snapshot, 1024)?;
        assert_eq!(
            fs::read(snapshot.join("crates/demo/target/config.rs"))?,
            b"source"
        );
        Ok(())
    }

    #[test]
    fn compiler_image_rechecks_under_persistent_lock() -> Result<(), Box<dyn Error>> {
        use crate::sandbox::Toolchain;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let source = tempfile::tempdir()?;
        let cache = RemovableTempDir::new()?;
        let bindir = source.path().join("bin");
        let rustlib = source.path().join("lib/rustlib");
        fs::create_dir_all(&bindir)?;
        fs::create_dir_all(&rustlib)?;
        for name in ["cargo", "rustc", "rustdoc"] {
            let executable = bindir.join(name);
            fs::write(&executable, b"fake tool")?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
        }
        fs::write(source.path().join("lib/librustc_driver-test.so"), b"driver")?;
        let toolchain = Toolchain {
            cargo: bindir.join("cargo"),
            rustc: bindir.join("rustc"),
        };
        let store = super::CompilerImageStore::new(cache.path())?;
        let staging_calls = AtomicUsize::new(0);
        let callback = |destination: &Path| -> Result<(), crate::sandbox::SandboxError> {
            staging_calls.fetch_add(1, Ordering::SeqCst);
            fs::create_dir_all(destination.join("bin")).map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            fs::create_dir_all(destination.join("lib/rustlib")).map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            for name in ["cargo", "rustc", "rustdoc"] {
                let executable = destination.join("bin").join(name);
                fs::write(&executable, b"cached").map_err(|error| {
                    crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    }
                })?;
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).map_err(
                    |error| crate::sandbox::SandboxError::Staging {
                        message: error.to_string(),
                    },
                )?;
            }
            fs::write(destination.join("lib/rustlib/marker"), b"cached").map_err(|error| {
                crate::sandbox::SandboxError::Staging {
                    message: error.to_string(),
                }
            })?;
            Ok(())
        };
        let (_, first_key) = store.prepare_toolchain(&toolchain, callback)?;
        let (second, second_key) = store.prepare_toolchain(&toolchain, |_| {
            Err(crate::sandbox::SandboxError::Staging {
                message: "cache unexpectedly missed".into(),
            })
        })?;
        assert_eq!(first_key, second_key);
        assert!(second.join("bin/cargo").is_file());
        fs::set_permissions(second.join("bin/rustc"), fs::Permissions::from_mode(0o755))?;
        fs::write(second.join("bin/rustc"), b"tamper")?;
        assert!(
            store
                .prepare_toolchain(&toolchain, |_| {
                    Err(crate::sandbox::SandboxError::Staging {
                        message: "corrupt image was unexpectedly reused".into(),
                    })
                })
                .is_err()
        );
        assert_eq!(staging_calls.load(Ordering::SeqCst), 1);
        assert!(
            cache
                .path()
                .join("images")
                .join(format!("{first_key}.lock"))
                .is_file()
        );
        Ok(())
    }

    #[tokio::test]
    async fn target_cache_slot_is_held_until_release_and_recovers() -> Result<(), Box<dyn Error>> {
        let worktree = tempfile::tempdir()?;
        let cache = tempfile::tempdir()?;
        fs::write(
            worktree.path().join("Cargo.toml"),
            "[package]\nname='tiny'\n",
        )?;
        let key = tree_digest(worktree.path()).ok_or("missing workspace fingerprint")?;
        let store = CompilerImageStore::new(cache.path())?;
        let request = crate::sandbox::JobRequest::CargoTest {
            package: String::from("tiny"),
            filter: None,
        };
        let private = cache.path().join("private-slot");
        let prepare = |path| {
            store.prepare_target(
                worktree.path(),
                worktree.path(),
                Some(&key),
                None,
                "toolchain",
                &request,
                path,
            )
        };
        let subscriber = cache.path().join("subscriber");
        let recovered_dir = cache.path().join("recovered");
        let first = prepare(&private).await?.ok_or("missing producer")?;
        {
            let cancelled = prepare(&subscriber);
            tokio::pin!(cancelled);
            tokio::select! {
                biased;
                _ = &mut cancelled => panic!("second producer admitted"),
                _ = std::future::ready(()) => {}
            }
        }
        assert!(!subscriber.exists());
        drop(first);
        let replacement = prepare(&recovered_dir)
            .await?
            .ok_or("no replacement producer")?;
        fs::write(recovered_dir.join("artifact"), b"recovered")?;
        let waiting = prepare(&subscriber);
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("partial output visible"),
            _ = std::future::ready(()) => {}
        }
        replacement.publish(true);
        let hit = waiting
            .await?
            .ok_or("subscriber did not reuse published bytes")?;
        assert_eq!(fs::read(subscriber.join("artifact"))?, b"recovered");
        assert!(!hit.publish);
        assert!(hit.lock.is_none());
        Ok(())
    }
}
