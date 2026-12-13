use std::io;
use std::path::Path;

use super::paths::to_absolute;

pub trait InstructionFs {
    fn path_exists(&self, path: &str) -> bool;
    fn is_directory(&self, path: &str) -> bool;
    fn read_file(&self, path: &str) -> io::Result<String>;
    fn path_identity(&self, path: &str) -> Option<String>;
}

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

pub fn identity_of(fs: &dyn InstructionFs, path: &str, cwd: &str) -> String {
    fs.path_identity(path)
        .unwrap_or_else(|| to_absolute(path, None, cwd))
}
