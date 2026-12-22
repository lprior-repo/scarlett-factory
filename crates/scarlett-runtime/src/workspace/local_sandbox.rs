use std::collections::BTreeMap;
use std::fmt;

use crate::workspace::path;

pub const LOCAL_SANDBOX_TIMEOUT_MS: u64 = 30_000;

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

pub const ROOT_ENV_KEY: &str = "SCARLETTCODE_LOCAL_SANDBOX_ROOT";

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

pub fn resolve_root(explicit: Option<&str>, env_root: Option<&str>, home: &str) -> String {
    if let Some(root) = explicit {
        return root.to_owned();
    }
    match env_root.map(str::trim).filter(|root| !root.is_empty()) {
        Some(root) => root.to_owned(),
        None => path::join(&[home, ".scarlettcode", "web", "sandboxes"]),
    }
}

pub enum SandboxEnv {
    Host(BTreeMap<String, String>),
    Fixed(BTreeMap<String, String>),
    PerSession(SessionEnvFn),
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSandboxSpec {
    pub id: String,
    pub working_directory: String,
    pub timeout_ms: u64,
    pub env: BTreeMap<String, String>,
}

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
