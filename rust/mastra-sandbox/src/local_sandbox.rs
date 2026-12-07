//! Local host sandbox spec (`sandbox/local-factory-sandbox.js`).
//!
//! Each session's sandbox is rooted at `join(root, sessionId)`, where the repository
//! checks out as a subdirectory. The original reads `process.env` and `os.homedir()`
//! itself; here those are passed in explicitly so the spec is pure and testable.

use std::collections::BTreeMap;
use std::fmt;

use mastra_workspace::path;

/// Command timeout the original gives every local sandbox (30 s).
pub const LOCAL_SANDBOX_TIMEOUT_MS: u64 = 30_000;

/// Host variables that reach sandbox commands; everything else stays out.
pub const HOST_ENV_KEYS: [&str; 13] = [
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "TERM",
    "TZ",
    "GIT_EXEC_PATH",
    "GIT_TEMPLATE_DIR",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

/// Environment variable naming the sandbox root when none is passed explicitly.
pub const ROOT_ENV_KEY: &str = "MASTRACODE_LOCAL_SANDBOX_ROOT";

/// Allow-listed host variables, read through `lookup`. An empty value is dropped,
/// matching the original's truthiness check.
pub fn host_env(lookup: impl Fn(&str) -> Option<String>) -> BTreeMap<String, String> {
    HOST_ENV_KEYS
        .iter()
        .filter_map(|key| {
            lookup(key)
                .filter(|value| !value.is_empty())
                .map(|value| ((*key).to_owned(), value))
        })
        .collect()
}

/// Resolve the sandbox root. An explicit root wins as given (even if empty, as `??`
/// only skips null). Otherwise the trimmed `MASTRACODE_LOCAL_SANDBOX_ROOT` is used when
/// non-empty, else `<home>/.mastracode/web/sandboxes`.
pub fn resolve_root(explicit: Option<&str>, env_root: Option<&str>, home: &str) -> String {
    if let Some(root) = explicit {
        return root.to_owned();
    }
    match env_root.map(str::trim).filter(|root| !root.is_empty()) {
        Some(root) => root.to_owned(),
        None => path::join(&[home, ".mastracode", "web", "sandboxes"]),
    }
}

/// How a session's sandbox environment is chosen: the host allow-list, a fixed map,
/// or a per-session function (the `env: ({ sessionId }) => ...` form).
pub enum SandboxEnv {
    Host(BTreeMap<String, String>),
    Fixed(BTreeMap<String, String>),
    PerSession(SessionEnvFn),
}

/// The per-session environment function: session id to the sandbox's env map.
pub type SessionEnvFn = Box<dyn Fn(&str) -> BTreeMap<String, String> + Send + Sync>;

impl fmt::Debug for SandboxEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Host(env) => f.debug_tuple("Host").field(env).finish(),
            Self::Fixed(env) => f.debug_tuple("Fixed").field(env).finish(),
            Self::PerSession(_) => f.write_str("PerSession(..)"),
        }
    }
}

/// The sandbox a session would run in: what the original `LocalSandbox` is constructed
/// with. Nothing is created on disk here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSandboxSpec {
    pub id: String,
    pub working_directory: String,
    pub timeout_ms: u64,
    pub env: BTreeMap<String, String>,
}

/// The `local` sandbox provider.
#[derive(Debug)]
pub struct LocalFactorySandbox {
    root: String,
    env: SandboxEnv,
}

impl LocalFactorySandbox {
    pub const PROVIDER: &'static str = "local";

    pub fn new(root: impl Into<String>, env: SandboxEnv) -> Self {
        Self {
            root: root.into(),
            env,
        }
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    /// The spec for `session_id`: rooted at `join(root, session_id)` with the
    /// environment this provider was configured with.
    pub fn create(&self, session_id: &str) -> LocalSandboxSpec {
        let env = match &self.env {
            SandboxEnv::Host(env) | SandboxEnv::Fixed(env) => env.clone(),
            SandboxEnv::PerSession(build) => build(session_id),
        };
        LocalSandboxSpec {
            id: session_id.to_owned(),
            working_directory: path::join(&[&self.root, session_id]),
            timeout_ms: LOCAL_SANDBOX_TIMEOUT_MS,
            env,
        }
    }
}

/// Scarlett's per-session environment (`src/mastra/index.ts`): the host allow-list with
/// `TMPDIR` pointed at `<root>/<session>/.tmp`. Returns the tmp directory the caller must
/// create (the original `mkdirSync(..., { recursive: true })`) with the environment.
pub fn scarlett_session_env(
    host_env: &BTreeMap<String, String>,
    root: &str,
    session_id: &str,
) -> (String, BTreeMap<String, String>) {
    let tmpdir = path::join(&[root, session_id, ".tmp"]);
    let mut env = host_env.clone();
    env.insert("TMPDIR".to_owned(), tmpdir.clone());
    (tmpdir, env)
}
