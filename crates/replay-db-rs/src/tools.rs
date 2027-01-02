use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::ReplayDbError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolPaths {
    pub initdb: PathBuf,
    pub pg_ctl: PathBuf,
}

impl ToolPaths {
    #[must_use]
    pub fn new(initdb: impl Into<PathBuf>, pg_ctl: impl Into<PathBuf>) -> Self {
        Self {
            initdb: initdb.into(),
            pg_ctl: pg_ctl.into(),
        }
    }

    pub fn from_path() -> Result<Self, ReplayDbError> {
        Ok(Self {
            initdb: resolve_tool("initdb")?,
            pg_ctl: resolve_tool("pg_ctl")?,
        })
    }

    pub(crate) fn validate(&self) -> Result<ValidatedToolPaths, ReplayDbError> {
        let initdb_path = validate_tool("initdb", &self.initdb)?;
        let pg_ctl_path = validate_tool("pg_ctl", &self.pg_ctl)?;
        Ok(ValidatedToolPaths {
            initdb_path,
            pg_ctl_path,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ValidatedToolPaths {
    initdb_path: OsString,
    pg_ctl_path: OsString,
}

impl ValidatedToolPaths {
    pub(crate) fn initdb_path(&self) -> &OsString {
        &self.initdb_path
    }

    pub(crate) fn pg_ctl_path(&self) -> &OsString {
        &self.pg_ctl_path
    }
}

fn validate_tool(name: &'static str, path: &Path) -> Result<OsString, ReplayDbError> {
    let missing = || ReplayDbError::ToolMissing {
        tool: name,
        path: path.to_path_buf(),
    };
    if !path.is_absolute() || path.file_name() != Some(name.as_ref()) {
        return Err(missing());
    }
    let canonical = path.canonicalize().map_err(|_| missing())?;
    if !canonical.is_file() || canonical.file_name() != Some(name.as_ref()) {
        return Err(missing());
    }
    std::env::join_paths([canonical.parent().ok_or_else(missing)?]).map_err(|_| missing())
}

fn resolve_tool(name: &'static str) -> Result<PathBuf, ReplayDbError> {
    let paths = match std::env::var_os("PATH") {
        Some(paths) => paths,
        None => OsString::new(),
    };
    for candidate in std::env::split_paths(&paths).map(|dir| dir.join(name)) {
        if !candidate.is_file() {
            continue;
        }
        match std::path::absolute(&candidate) {
            Ok(path) => return Ok(path),
            Err(_) => continue,
        }
    }
    Err(ReplayDbError::ToolMissing {
        tool: name,
        path: PathBuf::from(name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    #[test]
    fn configured_paths_must_name_the_requested_postgres_tools() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let initdb = directory.path().join("initdb");
        let pg_ctl = directory.path().join("pg_ctl");
        std::fs::write(&initdb, b"initdb")?;
        std::fs::write(&pg_ctl, b"pg_ctl")?;
        let validated = ToolPaths::new(&initdb, &pg_ctl).validate()?;
        assert_eq!(
            std::env::split_paths(validated.initdb_path())
                .next()
                .as_deref(),
            Some(directory.path())
        );
        assert_eq!(
            std::env::split_paths(validated.pg_ctl_path())
                .next()
                .as_deref(),
            Some(directory.path())
        );

        let wrong_initdb = directory.path().join("pg_ctl");
        assert!(matches!(
            ToolPaths::new(wrong_initdb, pg_ctl).validate(),
            Err(ReplayDbError::ToolMissing { tool: "initdb", .. })
        ));
        Ok(())
    }
}
