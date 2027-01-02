use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{CaptureError, METADATA_LIMIT, SMALL_OUTPUT_LIMIT, git_failure, io_failure};

pub(super) fn canonical_root(root: &Path) -> Result<PathBuf, CaptureError> {
    match fs::metadata(root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(CaptureError::NotRepository),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(CaptureError::Gone),
        Err(error) => return Err(io_failure(error)),
    }
    match fs::canonicalize(root) {
        Ok(root) => Ok(root),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(CaptureError::Gone),
        Err(error) => Err(io_failure(error)),
    }
}

pub(super) fn repository_git_dir(root: &Path) -> Result<PathBuf, CaptureError> {
    let dotgit = root.join(".git");
    let metadata = fs::symlink_metadata(&dotgit).map_err(|_| CaptureError::NotRepository)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(CaptureError::NotRepository);
    }
    let git_dir = fs::canonicalize(&dotgit).map_err(|_| CaptureError::NotRepository)?;
    if git_dir.parent() != Some(root.as_path()) {
        return Err(CaptureError::NotRepository);
    }
    for name in [
        "commondir",
        "gitdir",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        match fs::symlink_metadata(git_dir.join(name)) {
            Ok(_) => return Err(CaptureError::NotRepository),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_failure(error)),
        }
    }
    for name in ["objects", "objects/info", "objects/pack"] {
        match fs::symlink_metadata(git_dir.join(name)) {
            Ok(metadata) => {
                if !metadata.is_dir() || metadata.file_type().is_symlink() {
                    return Err(CaptureError::NotRepository);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_failure(error)),
        }
    }
    Ok(git_dir)
}
pub(super) fn resolve_head(git_dir: &Path) -> Result<Option<String>, CaptureError> {
    let bytes = read_regular(&git_dir.join("HEAD"), SMALL_OUTPUT_LIMIT).map_err(io_failure)?;
    let head = std::str::from_utf8(&bytes)
        .map_err(|_| git_failure("HEAD is not UTF-8"))?
        .trim();
    if valid_oid(head, head.len()) {
        return Ok(Some(head.to_owned()));
    }
    let reference = head
        .strip_prefix("ref: ")
        .ok_or_else(|| git_failure("HEAD does not name a commit"))?;
    resolve_reference(git_dir, reference)
}

pub(super) fn resolve_reference(
    git_dir: &Path,
    reference: &str,
) -> Result<Option<String>, CaptureError> {
    let mut reference = reference.to_owned();
    for _ in 0..8 {
        validate_reference(&reference)?;
        let loose = git_dir.join(&reference);
        if let Some(bytes) = read_optional(&loose, SMALL_OUTPUT_LIMIT).map_err(io_failure)? {
            let value = std::str::from_utf8(&bytes)
                .map_err(|_| git_failure("reference is not UTF-8"))?
                .trim();
            if let Some(next) = value.strip_prefix("ref: ") {
                reference = next.to_owned();
                continue;
            }
            return parse_oid(value)
                .map(Some)
                .ok_or_else(|| git_failure("invalid reference value"));
        }
        if let Some(bytes) =
            read_optional(&git_dir.join("packed-refs"), METADATA_LIMIT).map_err(io_failure)?
        {
            let packed =
                std::str::from_utf8(&bytes).map_err(|_| git_failure("packed-refs is not UTF-8"))?;
            for line in packed.lines() {
                if line.starts_with('#') || line.starts_with('^') {
                    continue;
                }
                let Some((oid, name)) = line.split_once(' ') else {
                    continue;
                };
                if name == reference {
                    return parse_oid(oid)
                        .map(Some)
                        .ok_or_else(|| git_failure("invalid packed reference"));
                }
            }
        }
        return Ok(None);
    }
    Err(git_failure("HEAD reference chain is too long"))
}

pub(super) fn validate_reference(reference: &str) -> Result<(), CaptureError> {
    if reference.len() > SMALL_OUTPUT_LIMIT
        || !reference.starts_with("refs/")
        || reference.contains(['\0', '\\', ' ', '~', '^', ':', '?', '*', '['])
        || reference.contains("..")
        || reference.contains("@{")
        || reference
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | "..") || part.ends_with('.'))
    {
        return Err(git_failure("unsafe HEAD reference"));
    }
    Ok(())
}

pub(super) fn parse_oid(value: &str) -> Option<String> {
    if valid_oid(value, value.len()) {
        Some(value.to_owned())
    } else {
        None
    }
}

pub(super) fn valid_oid(value: &str, length: usize) -> bool {
    value.len() == length
        && matches!(length, 40 | 64)
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn read_optional(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    match read_regular(path, limit) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(super) fn read_regular(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    let within_limit = match u64::try_from(limit) {
        Ok(limit) => metadata.len() <= limit,
        Err(_) => false,
    };
    if !metadata.file_type().is_file() || !within_limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid git metadata file",
        ));
    }
    fs::read(path)
}
