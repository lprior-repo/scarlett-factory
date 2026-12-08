//! Filesystem access for the AGENTS.md search. The injector only needs existence, directory
//! checks, file reads, and an identity used to deduplicate files reached by different spellings.

use std::io;
use std::path::Path;

use super::paths::to_absolute;

pub trait InstructionFs {
    fn path_exists(&self, path: &str) -> bool;
    fn is_directory(&self, path: &str) -> bool;
    fn read_file(&self, path: &str) -> io::Result<String>;
    /// Canonical identity of `path`, or `None` when the path cannot be resolved.
    fn path_identity(&self, path: &str) -> Option<String>;
}

/// Reads the real disk. Identity is the canonicalized path.
pub struct RealFs;

impl InstructionFs for RealFs {
    fn path_exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }

    fn is_directory(&self, path: &str) -> bool {
        Path::new(path).is_dir()
    }

    fn read_file(&self, path: &str) -> io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn path_identity(&self, path: &str) -> Option<String> {
        let canonical = std::fs::canonicalize(path).ok()?;
        Some(canonical.to_str()?.replace('\\', "/"))
    }
}

/// Identity of `path` for deduplication: the filesystem's canonical path when it resolves,
/// otherwise the absolute spelling.
pub fn identity_of(fs: &dyn InstructionFs, path: &str, cwd: &str) -> String {
    fs.path_identity(path)
        .unwrap_or_else(|| to_absolute(path, None, cwd))
}
