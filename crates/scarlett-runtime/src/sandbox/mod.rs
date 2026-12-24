pub mod bwrap;
pub mod compiler_image;
pub mod limits;
pub mod paths;
pub mod supervisor;
pub(crate) mod vendor;
pub(crate) mod vendor_fetch;

use std::path::PathBuf;
use std::time::Duration;

pub use limits::ResourceLimits;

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
    CargoTest {
        package: String,
        filter: Option<String>,
    },
    CargoCheck {
        package: String,
    },
    Probe(Probe),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Toolchain {
    pub cargo: PathBuf,
    pub rustc: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobSpec {
    pub roots: AllowedRoots,
    pub toolchain: Toolchain,
    pub request: JobRequest,
    pub directory: Option<PathBuf>,
    pub timeout: Duration,
    pub output_limit_bytes: usize,
    pub staging_limit_bytes: u64,
    pub cpu_seconds: Option<u64>,
    pub resources: ResourceLimits,
}

pub const DEFAULT_STAGING_LIMIT_BYTES: u64 = 2_147_483_648;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Succeeded,
    Failed {
        code: Option<i32>,
    },
    TimedOut,
    Cancelled,
    OutputLimit,
    /// The job was stopped at its process and thread cap, or the kernel killed
    /// part of it for lack of memory.
    ResourceLimit,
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
    #[error(
        "{path} is not a directory with a regular Cargo.toml and Cargo.lock; omit directory to use the repository root"
    )]
    NotCargoDirectory { path: PathBuf },
    #[error("invalid argument name: {value}")]
    InvalidName { value: String },
    #[error("missing tool: {path}")]
    MissingTool { path: PathBuf },
    #[error("spawn failed: {message}")]
    Spawn { message: String },
    #[error("staging failed: {message}")]
    Staging { message: String },
    #[error("compiler image changed during execution{quarantine_detail}")]
    CompilerImageChanged { quarantine_detail: String },
    #[error("sandbox isolation check failed: {message}")]
    Isolation { message: String },
    #[error("{name} must be a whole number from {min} to {max}")]
    InvalidLimit {
        name: &'static str,
        min: u64,
        max: u64,
    },
}

pub const STAT: &str = "/usr/bin/stat";
pub const CURL: &str = "/usr/bin/curl";
pub const SLEEP: &str = "/usr/bin/sleep";
