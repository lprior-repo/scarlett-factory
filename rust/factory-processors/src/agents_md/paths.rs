//! Path resolution for the AGENTS.md search, mirroring the dist's `toAbsolutePath`,
//! `isWithinRoot`, and Windows-aware dirname/join helpers.

use super::posix;
use super::win32;

/// True for drive-letter (`C:/…`, `c:\…`) and UNC (`//server/…`, `\\server\…`) paths.
pub fn uses_windows_semantics(path: &str) -> bool {
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\');
    drive || path.starts_with("//") || path.starts_with("\\\\")
}

/// Resolves `candidate` to an absolute path, following the dist's `toAbsolutePath`.
pub fn to_absolute(candidate: &str, base: Option<&str>, cwd: &str) -> String {
    let base = base.filter(|b| !b.is_empty());
    if uses_windows_semantics(candidate) {
        return win32::to_posix(&win32::normalize(candidate));
    }
    if let Some(base) = base
        && !candidate.starts_with('/')
        && uses_windows_semantics(base)
    {
        return win32::to_posix(&win32::resolve(base, candidate));
    }
    if candidate.starts_with('/') {
        return posix::normalize(candidate);
    }
    posix::normalize(&posix::resolve(base.unwrap_or(cwd), candidate, cwd))
}

/// `dirnamePreservingWindowsRoot`.
pub fn dirname(path: &str) -> String {
    if uses_windows_semantics(path) {
        win32::to_posix(&win32::dirname(path))
    } else {
        posix::dirname(path)
    }
}

/// `joinPreservingWindowsRoot`.
pub fn join(base: &str, child: &str) -> String {
    if uses_windows_semantics(base) {
        win32::to_posix(&win32::join(base, child))
    } else {
        posix::join(base, child)
    }
}

/// `isWithinRoot`: trailing slashes are ignored, Windows roots compare case-insensitively, and
/// an empty root accepts every candidate.
pub fn is_within_root(candidate: &str, root: &str) -> bool {
    let fold = |path: &str| {
        let folded = if uses_windows_semantics(root) {
            path.to_ascii_lowercase()
        } else {
            path.to_owned()
        };
        folded.trim_end_matches('/').to_owned()
    };
    let candidate = fold(candidate);
    let root = fold(root);
    candidate == root || candidate.starts_with(&format!("{root}/")) || root.is_empty()
}
