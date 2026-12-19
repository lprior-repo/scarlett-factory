use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::sandbox::{JobRequest, SandboxError, Toolchain};

const CP: &str = "/usr/bin/cp";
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

    pub(crate) fn prepare_toolchain<F>(
        &self,
        toolchain: &Toolchain,
        stage: F,
    ) -> Result<(PathBuf, String), SandboxError>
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

        let lock_path = images.join(format!("{image_key}.lock"));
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
        match fs::symlink_metadata(&image) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    quarantine_corrupt_image(&images, &image)?;
                    return Err(SandboxError::Staging {
                        message: "compiler image cache entry is not a directory".into(),
                    });
                } else if toolchain_metadata_digest(&root).as_deref() != Some(metadata_key.as_str())
                {
                    return Err(SandboxError::Staging {
                        message: "Rust toolchain changed while its compiler image was selected"
                            .into(),
                    });
                } else if let Err(error) =
                    verify_toolchain_image(&image, &staged_toolchain, &image_key)
                {
                    // Fail the current grant. Only a later preparation may rebuild.
                    quarantine_corrupt_image(&images, &image)?;
                    return Err(error);
                } else {
                    return Ok((staged_toolchain, image_key));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(staging_error(&image, error)),
        }
        let staging = tempfile::Builder::new()
            .prefix("compiler-image-")
            .tempdir_in(&images)
            .map_err(|error| staging_error(&images, error))?;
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
        if let Err(error) = staged_result {
            return Err(error);
        }
        match fs::rename(staging.path(), &image) {
            Ok(()) => {
                if let Err(error) = verify_toolchain_image(&image, &staged_toolchain, &image_key) {
                    // The staged bytes were replaced between the integrity
                    // stamp and the pin: never leave them where a reader
                    // would bind them.
                    quarantine_corrupt_image(&images, &image)?;
                    return Err(error);
                }
                Ok((staged_toolchain, image_key))
            }
            Err(error) => Err(staging_error(&image, error)),
        }
    }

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
            JobRequest::Probe(_) => {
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
    let executables_are_usable =
        ["bin/cargo", "bin/rustc", "bin/rustdoc"]
            .into_iter()
            .all(|name| {
                let entry = path.join(name);
                fs::metadata(&entry).is_ok_and(|metadata| {
                    metadata.is_file()
                        && metadata.mode() & 0o111 != 0
                        && entry
                            .canonicalize()
                            .is_ok_and(|resolved| resolved.starts_with(&root))
                })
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

pub(crate) fn snapshot_workspace(
    source: &Path,
    destination: &Path,
    limit: u64,
) -> Result<Option<String>, SandboxError> {
    let root = source
        .canonicalize()
        .map_err(|error| staging_error(source, error))?;
    let workspace_digest = tree_digest(&root);
    let before = workspace_digest.as_deref();
    let mut budget = CopyBudget {
        used: 0,
        entries: 0,
        limit,
    };
    let root_metadata = fs::symlink_metadata(&root).map_err(|error| staging_error(&root, error))?;
    if !root_metadata.is_dir() {
        return Err(SandboxError::Staging {
            message: format!("workspace root is not a directory: {}", root.display()),
        });
    }
    budget.entries = 1;
    fs::create_dir(destination).map_err(|error| staging_error(destination, error))?;
    let mut children: Vec<PathBuf> = fs::read_dir(&root)
        .map_err(|error| staging_error(&root, error))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()
        .map_err(|error| staging_error(&root, error))?;
    children.sort_by(|left, right| left.file_name().cmp(&right.file_name()));
    for child in children {
        if matches!(
            child.file_name().and_then(|name| name.to_str()),
            Some(".git" | "target")
        ) {
            continue;
        }
        let Some(name) = child.file_name() else {
            continue;
        };
        copy_workspace_entry(&root, &child, &destination.join(name), &mut budget, 1)?;
    }
    fs::set_permissions(destination, root_metadata.permissions())
        .map_err(|error| staging_error(destination, error))?;
    let copied = tree_digest(destination);
    if let Some(before) = before.as_deref()
        && (copied.as_deref() != Some(before) || tree_digest(&root).as_deref() != Some(before))
    {
        let _ = fs::remove_dir_all(destination);
        return Err(SandboxError::Staging {
            message: "workspace changed while its isolated snapshot was created".into(),
        });
    }
    Ok(copied)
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
        for tool in ["cargo", "rustc", "rustdoc"] {
            let path = bin.join(tool);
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
        for tool in ["cargo", "rustc", "rustdoc"] {
            let path = bin.join(tool);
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

fn verify_toolchain_image(
    image: &Path,
    toolchain: &Path,
    expected_key: &str,
) -> Result<(), SandboxError> {
    let receipt = image.join("integrity");
    let receipt_metadata =
        fs::symlink_metadata(&receipt).map_err(|error| staging_error(&receipt, error))?;
    if !receipt_metadata.is_file()
        || receipt_metadata.file_type().is_symlink()
        || receipt_metadata.len() > 256
    {
        return Err(SandboxError::Staging {
            message: "compiler image integrity receipt is corrupt".into(),
        });
    }
    let value = fs::read_to_string(&receipt).map_err(|error| staging_error(&receipt, error))?;
    let mut lines = value.lines();
    let key = lines.next();
    let expected_stamp = lines.next();
    if key != Some(expected_key)
        || expected_stamp.is_none_or(|stamp| !valid_digest(stamp))
        || lines.next().is_some()
        || !usable_toolchain(toolchain)
    {
        return Err(SandboxError::Staging {
            message: "compiler image integrity receipt is corrupt".into(),
        });
    }
    let actual_stamp = tree_metadata_digest(toolchain).ok_or_else(|| SandboxError::Staging {
        message: "unable to validate cached Rust toolchain".into(),
    })?;
    if Some(actual_stamp.as_str()) != expected_stamp {
        return Err(SandboxError::Staging {
            message: "cached Rust toolchain contents changed after staging".into(),
        });
    }
    Ok(())
}

fn tree_metadata_digest(root: &Path) -> Option<String> {
    let canonical = root.canonicalize().ok()?;
    digest_with(|writer| {
        writer.write_all(b"scarlett-toolchain-cache-v1")?;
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
        )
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
        if !skip_root_generated
            && !path
                .canonicalize()
                .is_ok_and(|resolved| resolved.starts_with(root))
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
    let mut writer = Blake3Writer(blake3::Hasher::new());
    write_input(&mut writer).ok()?;
    Some(writer.0.finalize().to_hex().to_string())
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
    use std::path::Path;

    use super::{CompilerImageStore, copy_on_write, tree_digest};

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
        let cache = tempfile::tempdir()?;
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
        fs::write(&driver, b"change")?;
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
        let cache = tempfile::tempdir()?;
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
        super::snapshot_workspace(source.path(), &snapshot, 1024)?;
        assert!(!snapshot.join("target").exists());
        fs::write(snapshot.join("src/lib.rs"), b"sandbox mutation")?;
        assert_eq!(fs::read(source.path().join("src/lib.rs"))?, b"source");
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
        let cache = tempfile::tempdir()?;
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
