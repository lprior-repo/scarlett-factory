use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum ReplayDbError {
    #[error("postgres tool missing: {tool} (searched {path})")]
    ToolMissing { tool: &'static str, path: PathBuf },

    #[error("spawn failed for {tool}: {message}")]
    Spawn {
        tool: &'static str,
        message: String,
        #[source]
        error: Box<std::io::Error>,
    },

    #[error("{tool} exceeded its timeout")]
    ToolTimeout { tool: &'static str },

    #[error("{tool} exited with code {code:?}: {stderr}")]
    ToolFailed {
        tool: &'static str,
        code: Option<i32>,
        stderr: String,
    },

    #[error(
        "postgres not ready on {host}:{port} after {attempts} attempts; last log output:\n{log}"
    )]
    ReadinessTimeout {
        host: &'static str,
        port: u16,
        attempts: u32,
        log: String,
    },

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),

    #[error("cannot remove cluster directory {path}: {message}")]
    Removal {
        path: PathBuf,
        message: String,
        #[source]
        error: Box<std::io::Error>,
    },
}
