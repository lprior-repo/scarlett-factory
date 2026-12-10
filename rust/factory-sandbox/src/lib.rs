pub mod bwrap;
pub mod paths;
pub mod supervisor;

use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedRoots {
    pub worktree: PathBuf,
    pub temp: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Probe {
    Stat { path: PathBuf },
    Tcp { port: u16 },
    Sleep { millis: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobRequest {
    CargoTest { package: String, filter: Option<String> },
    CargoCheck { package: String },
    Probe(Probe),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toolchain {
    pub cargo: PathBuf,
    pub rustc: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSpec {
    pub roots: AllowedRoots,
    pub toolchain: Toolchain,
    pub request: JobRequest,
    pub timeout: Duration,
    pub output_limit_bytes: usize,
    pub cpu_seconds: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Succeeded,
    Failed { code: Option<i32> },
    TimedOut,
    Cancelled,
    OutputLimit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobOutcome {
    pub status: JobStatus,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: Option<i32>,
    pub duration_millis: u64,
    pub process_group: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SandboxError {
    #[error("path is not absolute: {path}")]
    NotAbsolute { path: PathBuf },
    #[error("path escapes the allowed roots: {path}")]
    PathEscape { path: PathBuf },
    #[error("invalid argument name: {value}")]
    InvalidName { value: String },
    #[error("missing tool: {path}")]
    MissingTool { path: PathBuf },
    #[error("spawn failed: {message}")]
    Spawn { message: String },
}

pub const STAT: &str = "/usr/bin/stat";
pub const CURL: &str = "/usr/bin/curl";
pub const SLEEP: &str = "/usr/bin/sleep";