use std::path::PathBuf;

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

    pub(crate) fn validate(&self) -> Result<(), ReplayDbError> {
        if !self.initdb.is_file() {
            return Err(ReplayDbError::ToolMissing {
                tool: "initdb",
                path: self.initdb.clone(),
            });
        }
        if !self.pg_ctl.is_file() {
            return Err(ReplayDbError::ToolMissing {
                tool: "pg_ctl",
                path: self.pg_ctl.clone(),
            });
        }
        Ok(())
    }
}

fn resolve_tool(name: &'static str) -> Result<PathBuf, ReplayDbError> {
    let candidates = std::env::var_os("PATH").map_or_else(
        || vec![PathBuf::from(name)],
        |paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(name))
                .collect()
        },
    );
    candidates
        .into_iter()
        .find(|candidate| candidate.is_file())
        .ok_or(ReplayDbError::ToolMissing {
            tool: name,
            path: PathBuf::from(name),
        })
}
