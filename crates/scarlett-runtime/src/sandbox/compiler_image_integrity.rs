use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use rustix::fs::{FileType, Mode, OFlags, fstat, open, openat};
use rustix::io::Errno;
use super::{CACHE_COPY_LIMIT, PinnedToolchain, usable_toolchain};
use crate::sandbox::SandboxError;
pub(super) const HASH_DEPTH_LIMIT: usize = 128;
pub(super) const HASH_ENTRY_LIMIT: usize = 100_000;

pub(super) fn toolchain_metadata_digest(root: &Path) -> Option<String> {
    let canonical = root.canonicalize().ok()?;
    digest_with(|writer| {
        writer.write_all(b"scarlett-toolchain-metadata-v3")?;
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
        let optional = crate::sandbox::rust_gate::OPTIONAL_TOOLS;
        for tool in ["cargo", "rustc", "rustdoc"].into_iter().chain(optional.iter().copied()) {
            let path = bin.join(tool);
            if optional.contains(&tool) && fs::symlink_metadata(&path).is_err() {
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

pub(super) fn toolchain_content_digest(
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
        writer.write_all(b"scarlett-toolchain-content-v3")?;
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
        let optional = crate::sandbox::rust_gate::OPTIONAL_TOOLS;
        for tool in ["cargo", "rustc", "rustdoc"].into_iter().chain(optional.iter().copied()) {
            let path = bin.join(tool);
            if optional.contains(&tool) && fs::symlink_metadata(&path).is_err() {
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

pub(super) fn lock_image(images: &Path, key: &str) -> Result<File, SandboxError> {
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

pub(super) fn quarantine_pinned_image(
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

pub(super) fn pinned_toolchain_path(directory: &File) -> PathBuf {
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
pub(super) enum PinError {
    /// The cached bytes are provably damaged: a member is missing or
    /// replaced, or the receipt or tree stamp no longer matches.
    Corrupt(SandboxError),
    /// The check could not finish (descriptor exhaustion, device error, no
    /// procfs), so the image may still be intact.
    Unverified(SandboxError),
}

pub(super) fn corrupt(message: &str) -> PinError {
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

pub(super) fn pin_failure(path: &Path, error: io::Error) -> PinError {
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
pub(super) fn reject_pin_failure(images: &Path, image: &Path, failure: PinError) -> SandboxError {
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

pub(super) fn pin_verified_toolchain(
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

pub(super) fn tree_metadata_digest(root: &Path) -> Option<String> {
    let canonical = root.canonicalize().ok()?;
    tree_metadata_digest_from(&canonical).ok()
}

/// Metadata stamp of a tree; the error says why it could not be computed.
pub(super) fn tree_metadata_digest_from(root: &Path) -> io::Result<String> {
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

pub(super) fn tree_digest(root: &Path) -> Option<String> {
    content_digest(root, true)
}

pub(super) fn target_digest(root: &Path) -> Option<String> {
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

pub(super) fn digest_bytes(bytes: &[u8]) -> Option<String> {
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

pub(super) fn append_field(destination: &mut Vec<u8>, bytes: &[u8]) {
    let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    destination.extend_from_slice(&length.to_le_bytes());
    destination.extend_from_slice(bytes);
}

pub(super) fn tree_size(root: &Path) -> Option<u64> {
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

pub(super) fn staging_error(path: &Path, error: io::Error) -> SandboxError {
    SandboxError::Staging {
        message: format!("staging {}: {error}", path.display()),
    }
}
