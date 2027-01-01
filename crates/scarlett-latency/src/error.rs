use std::io;

#[derive(Debug, thiserror::Error)]
pub enum BenchError {
    #[error("usage: {0}")]
    Usage(String),
    #[error("database: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("engine: {0}")]
    Engine(String),
    #[error("workflow: {0}")]
    Workflow(String),
    #[error("http: {0}")]
    Http(String),
    #[error("prerequisite: {0}")]
    Prerequisite(String),
    #[error("server: {0}")]
    Server(String),
}

pub type Result<T> = std::result::Result<T, BenchError>;
