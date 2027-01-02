use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum ParityError {
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path}:{line}: {reason}")]
    Row {
        path: PathBuf,
        line: usize,
        reason: String,
    },
    #[error("source {source_name}: {reason}")]
    Extract {
        source_name: &'static str,
        reason: String,
    },
    #[error("manifest {path}: {reason}")]
    Manifest { path: PathBuf, reason: String },
    #[error("result file {path}: {reason}")]
    Results { path: PathBuf, reason: String },
    #[error("{path}:{line}: {reason}")]
    Input {
        path: PathBuf,
        line: usize,
        reason: String,
    },
    #[error("git in {path}: {reason}")]
    Git { path: PathBuf, reason: String },
    #[error("test command: {0}")]
    Command(String),
    #[error("usage: {0}")]
    Usage(String),
}

pub type Result<T> = std::result::Result<T, ParityError>;

pub fn io_error(path: &std::path::Path, source: std::io::Error) -> ParityError {
    ParityError::Io {
        path: path.to_path_buf(),
        source,
    }
}
