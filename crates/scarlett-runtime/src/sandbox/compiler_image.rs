use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::sandbox::{JobRequest, SandboxError, Toolchain};

#[path = "compiler_image_integrity.rs"]
mod integrity;
use integrity::{
    HASH_DEPTH_LIMIT, HASH_ENTRY_LIMIT, append_field, corrupt, digest_bytes, lock_image,
    pin_verified_toolchain, pinned_toolchain_path, quarantine_pinned_image, reject_pin_failure,
    staging_error, target_digest, toolchain_content_digest, toolchain_metadata_digest, tree_digest,
    tree_metadata_digest, tree_metadata_digest_from, tree_size,
};
#[cfg(test)]
use integrity::{PinError, pin_failure};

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
            JobRequest::RustGate { .. } | JobRequest::MoonCi { .. } | JobRequest::CargoClippy { .. }
            | JobRequest::CargoFmt | JobRequest::Probe(_) | JobRequest::ExactCargoTest { .. }
            | JobRequest::CargoIntegrationTest { .. } | JobRequest::CargoBenchmark { .. } => {
                fs::create_dir_all(private_target)
                    .map_err(|error| staging_error(private_target, error))?;
                return Ok(None);
            }
        };
        let mut key_input = Vec::with_capacity(
            vendor_key.len() + request_key.len() + image_key.len() + directory_key.len() + 112,
        );
        append_field(&mut key_input, b"factory-sandbox-target-v3:locked:offline:no-wrappers");
        append_field(&mut key_input, std::env::consts::ARCH.as_bytes());
        append_field(&mut key_input, std::env::consts::OS.as_bytes());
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
        && super::rust_gate::OPTIONAL_TOOLS.iter().all(|tool| {
            let name = format!("bin/{tool}");
            fs::symlink_metadata(path.join(&name)).is_err() || executable_is_usable(&name)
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

#[cfg(test)]
#[path = "compiler_image_tests.rs"]
mod tests;
