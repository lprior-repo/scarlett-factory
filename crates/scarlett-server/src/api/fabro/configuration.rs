use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

#[path = "configuration_http.rs"]
pub mod configuration_http;
#[cfg(test)]
#[path = "configuration-tests.rs"]
mod configuration_tests;

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ConfigurationKind {
    Environment,
    McpServer,
}

impl ConfigurationKind {
    pub fn noun(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::McpServer => "mcp server",
        }
    }
}

#[derive(Debug, Error)]
pub enum ConfigurationError {
    #[error("invalid {kind} id: {value:?}", kind = .kind.noun())]
    InvalidId {
        kind: ConfigurationKind,
        value: String,
    },
    #[error("invalid revision: expected 64 lowercase hexadecimal characters")]
    InvalidRevision,
    #[error("{kind} not found: {id}", kind = .kind.noun())]
    NotFound {
        kind: ConfigurationKind,
        id: ConfigurationId,
    },
    #[error("{kind} already exists: {id}", kind = .kind.noun())]
    AlreadyExists {
        kind: ConfigurationKind,
        id: ConfigurationId,
    },
    #[error("{kind} revision is stale: {id}", kind = .kind.noun())]
    StaleRevision {
        kind: ConfigurationKind,
        id: ConfigurationId,
    },
    #[error("environment is reserved and cannot be modified: {0}")]
    Reserved(ConfigurationId),
    #[error("environment is used by an automation: {0}")]
    EnvironmentInUse(ConfigurationId),
    #[error("{0}")]
    Validation(String),
    #[error("{kind} store operation failed", kind = .0.noun())]
    Store(ConfigurationKind),
}

impl ConfigurationError {
    fn store(kind: ConfigurationKind) -> Self {
        Self::Store(kind)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConfigurationId {
    kind: ConfigurationKind,
    value: String,
}

impl ConfigurationId {
    pub fn new(
        kind: ConfigurationKind,
        value: impl Into<String>,
    ) -> Result<Self, ConfigurationError> {
        let value = value.into();
        let mut bytes = value.bytes();
        let valid = bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            && value.len() <= 63
            && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        if valid {
            Ok(Self { kind, value })
        } else {
            Err(ConfigurationError::InvalidId { kind, value })
        }
    }

    pub fn as_str(&self) -> &str {
        &self.value
    }
}

impl fmt::Display for ConfigurationId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.value)
    }
}

impl Serialize for ConfigurationId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConfigurationRevision(String);

impl ConfigurationRevision {
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(format!("{:x}", Sha256::digest(bytes)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ConfigurationRevision {
    type Err = ConfigurationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            Ok(Self(value.to_owned()))
        } else {
            Err(ConfigurationError::InvalidRevision)
        }
    }
}

impl fmt::Display for ConfigurationRevision {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Serialize for ConfigurationRevision {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

pub use crate::units::parity::ProjectScope as Scope;

#[derive(Debug, Clone, Copy)]
pub struct RouteMetadata {
    pub method: &'static str,
    pub path: &'static str,
    pub operation: &'static str,
    pub requires_if_match: bool,
    pub success_status: u16,
    pub returns_etag: bool,
}

pub const CONFIGURATION_ROUTES: [RouteMetadata; 10] = [
    RouteMetadata {
        method: "GET",
        path: "/api/v1/mcp-servers",
        operation: "listMcpServers",
        requires_if_match: false,
        success_status: 200,
        returns_etag: false,
    },
    RouteMetadata {
        method: "POST",
        path: "/api/v1/mcp-servers",
        operation: "createMcpServer",
        requires_if_match: false,
        success_status: 201,
        returns_etag: true,
    },
    RouteMetadata {
        method: "GET",
        path: "/api/v1/mcp-servers/{id}",
        operation: "retrieveMcpServer",
        requires_if_match: false,
        success_status: 200,
        returns_etag: true,
    },
    RouteMetadata {
        method: "PUT",
        path: "/api/v1/mcp-servers/{id}",
        operation: "replaceMcpServer",
        requires_if_match: true,
        success_status: 200,
        returns_etag: true,
    },
    RouteMetadata {
        method: "DELETE",
        path: "/api/v1/mcp-servers/{id}",
        operation: "deleteMcpServer",
        requires_if_match: true,
        success_status: 204,
        returns_etag: false,
    },
    RouteMetadata {
        method: "GET",
        path: "/api/v1/environments",
        operation: "listEnvironments",
        requires_if_match: false,
        success_status: 200,
        returns_etag: false,
    },
    RouteMetadata {
        method: "POST",
        path: "/api/v1/environments",
        operation: "createEnvironment",
        requires_if_match: false,
        success_status: 201,
        returns_etag: false,
    },
    RouteMetadata {
        method: "GET",
        path: "/api/v1/environments/{id}",
        operation: "retrieveEnvironment",
        requires_if_match: false,
        success_status: 200,
        returns_etag: true,
    },
    RouteMetadata {
        method: "PUT",
        path: "/api/v1/environments/{id}",
        operation: "replaceEnvironment",
        requires_if_match: true,
        success_status: 200,
        returns_etag: true,
    },
    RouteMetadata {
        method: "DELETE",
        path: "/api/v1/environments/{id}",
        operation: "deleteEnvironment",
        requires_if_match: true,
        success_status: 204,
        returns_etag: false,
    },
];

pub fn configuration_routes() -> &'static [RouteMetadata; 10] {
    &CONFIGURATION_ROUTES
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpHttpProtocol {
    #[default]
    StreamableHttp,
    Sse,
}

impl McpHttpProtocol {
    fn as_str(self) -> &'static str {
        match self {
            Self::StreamableHttp => "streamable_http",
            Self::Sse => "sse",
        }
    }

    fn parse(value: &str) -> Result<Self, ConfigurationError> {
        match value {
            "streamable_http" => Ok(Self::StreamableHttp),
            "sse" => Ok(Self::Sse),
            _ => Err(ConfigurationError::store(ConfigurationKind::McpServer)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpTransport {
    Stdio {
        command: Vec<String>,
        env: HashMap<String, String>,
    },
    Http {
        #[serde(default)]
        protocol: McpHttpProtocol,
        url: String,
        headers: HashMap<String, String>,
    },
    Sandbox {
        #[serde(default)]
        protocol: McpHttpProtocol,
        command: Vec<String>,
        port: u16,
        env: HashMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum McpTransportView {
    Stdio {
        command: Vec<String>,
        env_keys: Vec<String>,
    },
    Http {
        protocol: McpHttpProtocol,
        url: String,
        header_keys: Vec<String>,
    },
    Sandbox {
        protocol: McpHttpProtocol,
        command: Vec<String>,
        port: u16,
        env_keys: Vec<String>,
    },
}

impl From<&McpTransport> for McpTransportView {
    fn from(transport: &McpTransport) -> Self {
        match transport {
            McpTransport::Stdio { command, env } => Self::Stdio {
                command: command.clone(),
                env_keys: sorted_keys(env),
            },
            McpTransport::Http {
                protocol,
                url,
                headers,
            } => Self::Http {
                protocol: *protocol,
                url: url.clone(),
                header_keys: sorted_keys(headers),
            },
            McpTransport::Sandbox {
                protocol,
                command,
                port,
                env,
            } => Self::Sandbox {
                protocol: *protocol,
                command: command.clone(),
                port: *port,
                env_keys: sorted_keys(env),
            },
        }
    }
}

fn sorted_keys(map: &HashMap<String, String>) -> Vec<String> {
    let mut keys = map.keys().cloned().collect::<Vec<_>>();
    keys.sort();
    keys
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerReplace {
    pub display_name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub transport: McpTransport,
    pub startup_timeout_secs: u64,
    pub tool_timeout_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerDraft {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub transport: McpTransport,
    pub startup_timeout_secs: u64,
    pub tool_timeout_secs: u64,
}

impl McpServerDraft {
    pub fn replacement(&self) -> McpServerReplace {
        McpServerReplace {
            display_name: self.display_name.clone(),
            description: self.description.clone(),
            transport: self.transport.clone(),
            startup_timeout_secs: self.startup_timeout_secs,
            tool_timeout_secs: self.tool_timeout_secs,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct McpServer {
    pub id: ConfigurationId,
    pub revision: ConfigurationRevision,
    pub replacement: McpServerReplace,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct McpServerView {
    pub id: ConfigurationId,
    pub revision: ConfigurationRevision,
    pub display_name: String,
    pub description: Option<String>,
    pub transport: McpTransportView,
    pub startup_timeout_secs: u64,
    pub tool_timeout_secs: u64,
}

impl From<&McpServer> for McpServerView {
    fn from(server: &McpServer) -> Self {
        Self {
            id: server.id.clone(),
            revision: server.revision.clone(),
            display_name: server.replacement.display_name.clone(),
            description: server.replacement.description.clone(),
            transport: (&server.replacement.transport).into(),
            startup_timeout_secs: server.replacement.startup_timeout_secs,
            tool_timeout_secs: server.replacement.tool_timeout_secs,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Size(u64);

impl Size {
    pub fn as_bytes(self) -> u64 {
        self.0
    }
}

impl fmt::Display for Size {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        const KB: u64 = 1_000;
        const MB: u64 = 1_000_000;
        const GB: u64 = 1_000_000_000;
        const TB: u64 = 1_000_000_000_000;
        if self.0 != 0 && self.0.is_multiple_of(TB) {
            write!(formatter, "{}TB", self.0 / TB)
        } else if self.0 != 0 && self.0.is_multiple_of(GB) {
            write!(formatter, "{}GB", self.0 / GB)
        } else if self.0 != 0 && self.0.is_multiple_of(MB) {
            write!(formatter, "{}MB", self.0 / MB)
        } else if self.0 != 0 && self.0.is_multiple_of(KB) {
            write!(formatter, "{}KB", self.0 / KB)
        } else {
            write!(formatter, "{}B", self.0)
        }
    }
}

impl FromStr for Size {
    type Err = ConfigurationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.contains('.') {
            return Err(ConfigurationError::Validation(format!(
                "invalid size {value:?}"
            )));
        }
        let split = trimmed
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(trimmed.len());
        let number = trimmed[..split]
            .parse::<u64>()
            .map_err(|_| ConfigurationError::Validation(format!("invalid size {value:?}")))?;
        let multiplier = match &trimmed[split..] {
            "" | "GB" => 1_000_000_000,
            "B" => 1,
            "KB" => 1_000,
            "MB" => 1_000_000,
            "TB" => 1_000_000_000_000,
            "KiB" => 1_024,
            "MiB" => 1_048_576,
            "GiB" => 1_073_741_824,
            "TiB" => 1_099_511_627_776,
            unit => {
                return Err(ConfigurationError::Validation(format!(
                    "invalid size unit {unit:?}"
                )));
            }
        };
        number
            .checked_mul(multiplier)
            .map(Self)
            .ok_or_else(|| ConfigurationError::Validation(format!("size {value:?} overflows u64")))
    }
}

impl Serialize for Size {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Size {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            String(String),
            Integer(u64),
        }
        match Repr::deserialize(deserializer)? {
            Repr::String(value) => value.parse().map_err(serde::de::Error::custom),
            Repr::Integer(value) => value
                .checked_mul(1_000_000_000)
                .map(Self)
                .ok_or_else(|| serde::de::Error::custom("size overflows u64")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Duration(u64);

impl Duration {
    pub fn as_millis(self) -> u64 {
        self.0
    }
}

impl fmt::Display for Duration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0 == 0 {
            return formatter.write_str("0s");
        }
        for (unit, suffix) in [
            (86_400_000, "d"),
            (3_600_000, "h"),
            (60_000, "m"),
            (1_000, "s"),
        ] {
            if self.0.is_multiple_of(unit) {
                return write!(formatter, "{}{suffix}", self.0 / unit);
            }
        }
        write!(formatter, "{}ms", self.0)
    }
}

impl FromStr for Duration {
    type Err = ConfigurationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let trimmed = value.trim();
        let split = trimmed
            .find(|character: char| !character.is_ascii_digit())
            .ok_or_else(|| {
                ConfigurationError::Validation(format!("invalid duration {value:?}: missing unit"))
            })?;
        if split == 0 {
            return Err(ConfigurationError::Validation(format!(
                "invalid duration {value:?}"
            )));
        }
        let number = trimmed[..split]
            .parse::<u64>()
            .map_err(|_| ConfigurationError::Validation(format!("invalid duration {value:?}")))?;
        let multiplier = match &trimmed[split..] {
            "ms" => 1,
            "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            unit => {
                return Err(ConfigurationError::Validation(format!(
                    "invalid duration unit {unit:?}"
                )));
            }
        };
        number.checked_mul(multiplier).map(Self).ok_or_else(|| {
            ConfigurationError::Validation(format!("duration {value:?} overflows u64"))
        })
    }
}

impl Serialize for Duration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Duration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl Duration {
    fn parse_stored(value: &str) -> Result<Self, ConfigurationError> {
        value
            .parse()
            .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageSettings {
    pub docker: Option<String>,
    pub dockerfile: Option<DockerfileSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum DockerfileSource {
    Inline { value: String },
    Path { path: String },
}

impl DockerfileSource {
    fn inline_value(&self) -> Result<&str, ConfigurationError> {
        match self {
            Self::Inline { value } => Ok(value),
            Self::Path { .. } => Err(ConfigurationError::Validation("Dockerfile path sources are not supported by the environments REST API; use inline Dockerfile content".to_owned())),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceSettings {
    pub cpu: Option<i32>,
    pub memory: Option<Size>,
    pub disk: Option<Size>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkMode {
    #[default]
    AllowAll,
    Block,
    CidrAllowList,
}

impl NetworkMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::AllowAll => "allow_all",
            Self::Block => "block",
            Self::CidrAllowList => "cidr_allow_list",
        }
    }

    fn parse_stored(value: &str) -> Result<Self, ConfigurationError> {
        match value {
            "allow_all" => Ok(Self::AllowAll),
            "block" => Ok(Self::Block),
            "cidr_allow_list" => Ok(Self::CidrAllowList),
            _ => Err(ConfigurationError::store(ConfigurationKind::Environment)),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkSettings {
    pub mode: NetworkMode,
    pub allow: Vec<String>,
}

fn default_stop_on_terminal() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LifecycleSettings {
    pub preserve: bool,
    #[serde(default = "default_stop_on_terminal")]
    pub stop_on_terminal: bool,
    pub auto_stop: Option<Duration>,
}

impl Default for LifecycleSettings {
    fn default() -> Self {
        Self {
            preserve: false,
            stop_on_terminal: true,
            auto_stop: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentSettings {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub image: ImageSettings,
    pub resources: ResourceSettings,
    pub network: NetworkSettings,
    pub lifecycle: LifecycleSettings,
    pub labels: HashMap<String, String>,
    pub env: HashMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentCreateRequest {
    pub id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub image: ImageSettings,
    pub resources: ResourceSettings,
    pub network: NetworkSettings,
    pub lifecycle: LifecycleSettings,
    pub labels: HashMap<String, String>,
    pub env: HashMap<String, String>,
}

impl EnvironmentCreateRequest {
    pub fn settings(&self) -> EnvironmentSettings {
        EnvironmentSettings {
            provider: self.provider.clone(),
            cwd: self.cwd.clone(),
            image: self.image.clone(),
            resources: self.resources.clone(),
            network: self.network.clone(),
            lifecycle: self.lifecycle.clone(),
            labels: self.labels.clone(),
            env: self.env.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Environment {
    pub id: ConfigurationId,
    pub revision: ConfigurationRevision,
    #[serde(flatten)]
    pub settings: EnvironmentSettings,
}

pub trait HostProcessPolicy: Send + Sync {
    fn enabled(&self) -> bool;
}

#[derive(Debug, Clone, Copy)]
pub struct SettingsHostProcessPolicy {
    enabled: bool,
}

impl SettingsHostProcessPolicy {
    pub fn from_environment() -> Self {
        let path = std::env::var_os("SCARLETT_FABRO_SETTINGS")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| std::path::PathBuf::from(home).join(".fabro/settings.toml"))
            });
        let enabled = path
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|source| toml::from_str::<toml::Value>(&source).ok())
            .and_then(|settings| {
                settings
                    .get("server")?
                    .get("sandbox")?
                    .get("host_processes")?
                    .get("enabled")?
                    .as_bool()
            })
            .unwrap_or(false);
        Self { enabled }
    }
}

impl HostProcessPolicy for SettingsHostProcessPolicy {
    fn enabled(&self) -> bool {
        self.enabled
    }
}

pub fn validate_mcp_replacement(
    replacement: &McpServerReplace,
    host_processes: &dyn HostProcessPolicy,
) -> Result<(), ConfigurationError> {
    if replacement.display_name.trim().is_empty() {
        return Err(ConfigurationError::Validation(
            "mcp server display name must not be empty".to_owned(),
        ));
    }
    for (field, value) in [
        ("startup_timeout_secs", replacement.startup_timeout_secs),
        ("tool_timeout_secs", replacement.tool_timeout_secs),
    ] {
        i64::try_from(value).map_err(|_| {
            ConfigurationError::Validation(format!(
                "mcp server {field} value {value} exceeds the signed 64-bit range"
            ))
        })?;
    }
    match &replacement.transport {
        McpTransport::Stdio { command, .. } => {
            if !host_processes.enabled() {
                return Err(ConfigurationError::Validation("stdio MCP servers run in the run's worker on the server host, outside the sandbox, and host processes are disabled; set `[server.sandbox.host_processes] enabled = true` in the server's settings.toml to allow them, or use a `sandbox` or `http` server".to_owned()));
            }
            validate_command(command)?;
        }
        McpTransport::Sandbox { command, .. } => validate_command(command)?,
        McpTransport::Http { url, .. } if url.trim().is_empty() => {
            return Err(ConfigurationError::Validation(
                "mcp server transport is invalid: url must not be empty".to_owned(),
            ));
        }
        McpTransport::Http { .. } => {}
    }
    reject_nul_mcp(replacement)
}

fn validate_command(command: &[String]) -> Result<(), ConfigurationError> {
    if command
        .first()
        .is_none_or(|program| program.trim().is_empty())
    {
        Err(ConfigurationError::Validation(
            "mcp server transport is invalid: command program must not be empty".to_owned(),
        ))
    } else {
        Ok(())
    }
}

fn reject_nul(field: &str, value: &str) -> Result<(), ConfigurationError> {
    if value.contains('\0') {
        Err(ConfigurationError::Validation(format!(
            "{field} contains a NUL character"
        )))
    } else {
        Ok(())
    }
}

fn reject_nul_mcp(replacement: &McpServerReplace) -> Result<(), ConfigurationError> {
    reject_nul("display_name", &replacement.display_name)?;
    if let Some(description) = &replacement.description {
        reject_nul("description", description)?;
    }
    match &replacement.transport {
        McpTransport::Stdio { command, env } | McpTransport::Sandbox { command, env, .. } => {
            for value in command {
                reject_nul("command", value)?;
            }
            for (key, value) in env {
                reject_nul("env", key)?;
                reject_nul("env", value)?;
            }
        }
        McpTransport::Http { url, headers, .. } => {
            reject_nul("url", url)?;
            for (key, value) in headers {
                reject_nul("headers", key)?;
                reject_nul("headers", value)?;
            }
        }
    }
    Ok(())
}

pub fn validate_environment(settings: &EnvironmentSettings) -> Result<(), ConfigurationError> {
    if settings.provider.trim().is_empty() {
        return Err(ConfigurationError::Validation(
            "environment provider must not be empty".to_owned(),
        ));
    }
    if let Some(cwd) = settings.cwd.as_deref() {
        reject_nul("cwd", cwd)?;
        if !std::path::Path::new(cwd).is_absolute() {
            return Err(ConfigurationError::Validation(format!(
                "environment.cwd must be an absolute path: {cwd:?}"
            )));
        }
    }
    if settings.provider == "local" && settings.network.mode != NetworkMode::AllowAll {
        return Err(ConfigurationError::Validation(format!(
            "environment.network.mode {} is invalid: local environments cannot enforce blocked or CIDR allow-list networking",
            settings.network.mode.as_str()
        )));
    }
    if let Some(dockerfile) = &settings.image.dockerfile {
        dockerfile.inline_value()?;
    }
    for (field, value) in [
        ("provider", Some(settings.provider.as_str())),
        ("image.docker", settings.image.docker.as_deref()),
    ] {
        if let Some(value) = value {
            reject_nul(field, value)?;
        }
    }
    if let Some(dockerfile) = &settings.image.dockerfile {
        reject_nul("image.dockerfile", dockerfile.inline_value()?)?;
    }
    for value in &settings.network.allow {
        reject_nul("network.allow", value)?;
    }
    for (key, value) in &settings.labels {
        reject_nul("labels", key)?;
        reject_nul("labels", value)?;
    }
    for (key, value) in &settings.env {
        reject_nul("env", key)?;
        reject_nul("env", value)?;
    }
    Ok(())
}

#[derive(Serialize)]
struct PersistedMcpServer<'a> {
    display_name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    transport: &'a McpTransport,
    startup_timeout_secs: u64,
    tool_timeout_secs: u64,
}

fn mcp_canonical_bytes(replacement: &McpServerReplace) -> Result<Vec<u8>, ConfigurationError> {
    toml::to_string_pretty(&PersistedMcpServer {
        display_name: &replacement.display_name,
        description: replacement.description.as_deref(),
        transport: &replacement.transport,
        startup_timeout_secs: replacement.startup_timeout_secs,
        tool_timeout_secs: replacement.tool_timeout_secs,
    })
    .map(String::into_bytes)
    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))
}

fn mcp_revision(replacement: &McpServerReplace) -> Result<ConfigurationRevision, ConfigurationError> {
    Ok(ConfigurationRevision::from_bytes(&mcp_canonical_bytes(replacement)?))
}

#[derive(Serialize, Default)]
struct EnvironmentLayer<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image: Option<ImageLayer<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resources: Option<ResourcesLayer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    network: Option<NetworkLayer<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lifecycle: Option<LifecycleLayer>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    labels: BTreeMap<&'a str, &'a str>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<&'a str, &'a str>,
}

#[derive(Serialize)]
struct ImageLayer<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    docker: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dockerfile: Option<&'a str>,
}

#[derive(Serialize)]
struct ResourcesLayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk: Option<String>,
}

#[derive(Serialize)]
struct NetworkLayer<'a> {
    mode: &'a str,
    #[serde(skip_serializing_if = "slice_is_empty")]
    allow: &'a [String],
}

fn slice_is_empty<T>(values: &[T]) -> bool {
    values.is_empty()
}

#[derive(Serialize)]
struct LifecycleLayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    preserve: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_on_terminal: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_stop: Option<String>,
}

fn environment_layer(settings: &EnvironmentSettings) -> Result<EnvironmentLayer<'_>, ConfigurationError> {
    let image = if settings.image.docker.is_none() && settings.image.dockerfile.is_none() {
        None
    } else {
        Some(ImageLayer {
            docker: settings.image.docker.as_deref(),
            dockerfile: settings
                .image
                .dockerfile
                .as_ref()
                .map(DockerfileSource::inline_value)
                .transpose()?,
        })
    };
    let resources = if settings.resources.cpu.is_none()
        && settings.resources.memory.is_none()
        && settings.resources.disk.is_none()
    {
        None
    } else {
        Some(ResourcesLayer {
            cpu: settings.resources.cpu,
            memory: settings.resources.memory.as_ref().map(ToString::to_string),
            disk: settings.resources.disk.as_ref().map(ToString::to_string),
        })
    };
    let network =
        if settings.network.mode == NetworkMode::AllowAll && settings.network.allow.is_empty() {
            None
        } else {
            Some(NetworkLayer {
                mode: settings.network.mode.as_str(),
                allow: &settings.network.allow,
            })
        };
    let lifecycle = if !settings.lifecycle.preserve
        && settings.lifecycle.stop_on_terminal
        && settings.lifecycle.auto_stop.is_none()
    {
        None
    } else {
        Some(LifecycleLayer {
            preserve: settings.lifecycle.preserve.then_some(true),
            stop_on_terminal: (!settings.lifecycle.stop_on_terminal).then_some(false),
            auto_stop: settings.lifecycle.auto_stop.map(|duration| duration.to_string()),
        })
    };
    Ok(EnvironmentLayer {
        provider: Some(&settings.provider),
        cwd: settings.cwd.as_deref(),
        image,
        resources,
        network,
        lifecycle,
        labels: settings
            .labels
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect(),
        env: settings
            .env
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect(),
    })
}

fn environment_canonical_bytes(
    settings: &EnvironmentSettings,
) -> Result<Vec<u8>, ConfigurationError> {
    toml::to_string(&environment_layer(settings)?)
        .map(String::into_bytes)
        .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))
}

fn environment_revision(
    settings: &EnvironmentSettings,
) -> Result<ConfigurationRevision, ConfigurationError> {
    Ok(ConfigurationRevision::from_bytes(&environment_canonical_bytes(settings)?))
}

pub trait McpServerStore: Send + Sync {
    fn list(&self, scope: Scope) -> BoxFuture<Result<Vec<McpServer>, ConfigurationError>>;
    fn get(
        &self,
        scope: Scope,
        id: ConfigurationId,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>>;
    fn create(
        &self,
        scope: Scope,
        id: ConfigurationId,
        draft: McpServerReplace,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>>;
    fn replace(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
        replacement: McpServerReplace,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>>;
    fn delete(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
    ) -> BoxFuture<Result<(), ConfigurationError>>;
}

pub trait EnvironmentStore: Send + Sync {
    fn list(&self, scope: Scope) -> BoxFuture<Result<Vec<Environment>, ConfigurationError>>;
    fn get(
        &self,
        scope: Scope,
        id: ConfigurationId,
    ) -> BoxFuture<Result<Environment, ConfigurationError>>;
    fn create(
        &self,
        scope: Scope,
        id: ConfigurationId,
        settings: EnvironmentSettings,
    ) -> BoxFuture<Result<Environment, ConfigurationError>>;
    fn replace(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
        settings: EnvironmentSettings,
    ) -> BoxFuture<Result<Environment, ConfigurationError>>;
    fn delete(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
    ) -> BoxFuture<Result<(), ConfigurationError>>;
}

pub trait AutomationReferences: Send + Sync {
    fn references_environment(
        &self,
        scope: Scope,
        environment_id: &str,
    ) -> BoxFuture<Result<bool, ConfigurationError>>;
}

pub struct UnavailableAutomationReferences;

impl AutomationReferences for UnavailableAutomationReferences {
    fn references_environment(
        &self,
        _scope: Scope,
        _environment_id: &str,
    ) -> BoxFuture<Result<bool, ConfigurationError>> {
        Box::pin(async { Err(ConfigurationError::store(ConfigurationKind::Environment)) })
    }
}

#[derive(Clone)]
pub struct PgConfigurationStore {
    pool: PgPool,
}

impl PgConfigurationStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn environment_id(value: String) -> Result<ConfigurationId, ConfigurationError> {
    ConfigurationId::new(ConfigurationKind::Environment, value)
        .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))
}

fn mcp_id(value: String) -> Result<ConfigurationId, ConfigurationError> {
    ConfigurationId::new(ConfigurationKind::McpServer, value)
        .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))
}

fn stored_revision(
    value: String,
    kind: ConfigurationKind,
) -> Result<ConfigurationRevision, ConfigurationError> {
    value.parse().map_err(|_| ConfigurationError::store(kind))
}

fn stored_map(
    value: Option<serde_json::Value>,
    kind: ConfigurationKind,
) -> Result<HashMap<String, String>, ConfigurationError> {
    match value {
        None => Ok(HashMap::new()),
        Some(value) => serde_json::from_value(value).map_err(|_| ConfigurationError::store(kind)),
    }
}

fn stored_string_list(
    value: Option<serde_json::Value>,
    kind: ConfigurationKind,
) -> Result<Vec<String>, ConfigurationError> {
    match value {
        None => Ok(Vec::new()),
        Some(value) => serde_json::from_value(value).map_err(|_| ConfigurationError::store(kind)),
    }
}

fn map_json(map: &HashMap<String, String>) -> Result<serde_json::Value, ConfigurationError> {
    let sorted = map.iter().collect::<BTreeMap<_, _>>();
    serde_json::to_value(sorted).map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))
}

fn list_json(values: &[String]) -> Result<serde_json::Value, ConfigurationError> {
    serde_json::to_value(values).map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))
}

struct CasOutcome {
    changed: bool,
    actual_revision: Option<String>,
}

fn cas_error(
    kind: ConfigurationKind,
    id: &ConfigurationId,
    outcome: CasOutcome,
) -> ConfigurationError {
    match outcome.actual_revision {
        Some(_) => ConfigurationError::StaleRevision {
            kind,
            id: id.clone(),
        },
        None => ConfigurationError::NotFound {
            kind,
            id: id.clone(),
        },
    }
}

fn local_environment() -> Result<Environment, ConfigurationError> {
    let settings = EnvironmentSettings {
        provider: "local".to_owned(),
        cwd: None,
        image: ImageSettings::default(),
        resources: ResourceSettings::default(),
        network: NetworkSettings::default(),
        lifecycle: LifecycleSettings::default(),
        labels: HashMap::new(),
        env: HashMap::new(),
    };
    let revision = environment_revision(&settings)?;
    Ok(Environment {
        id: ConfigurationId::new(ConfigurationKind::Environment, "local")?,
        revision,
        settings,
    })
}

fn default_environment() -> Result<Environment, ConfigurationError> {
    let settings = EnvironmentSettings {
        provider: "docker".to_owned(),
        cwd: None,
        image: ImageSettings {
            docker: Some("buildpack-deps:noble".to_owned()),
            dockerfile: None,
        },
        resources: ResourceSettings {
            cpu: Some(2),
            memory: Some("4GB".parse()?),
            disk: None,
        },
        network: NetworkSettings::default(),
        lifecycle: LifecycleSettings::default(),
        labels: HashMap::new(),
        env: HashMap::new(),
    };
    let revision = environment_revision(&settings)?;
    Ok(Environment {
        id: ConfigurationId::new(ConfigurationKind::Environment, "default")?,
        revision,
        settings,
    })
}

fn mcp_from_row(row: &sqlx::postgres::PgRow) -> Result<McpServer, ConfigurationError> {
    let kind = ConfigurationKind::McpServer;
    let id = mcp_id(row.try_get("id").map_err(|_| ConfigurationError::store(kind))?)?;
    let revision = stored_revision(
        row.try_get("revision")
            .map_err(|_| ConfigurationError::store(kind))?,
        kind,
    )?;
    let transport_type: String = row
        .try_get("transport_type")
        .map_err(|_| ConfigurationError::store(kind))?;
    let protocol: Option<String> = row
        .try_get("protocol")
        .map_err(|_| ConfigurationError::store(kind))?;
    let command_json: Option<serde_json::Value> = row
        .try_get("command_json")
        .map_err(|_| ConfigurationError::store(kind))?;
    let url: Option<String> = row
        .try_get("url")
        .map_err(|_| ConfigurationError::store(kind))?;
    let port: Option<i32> = row
        .try_get("port")
        .map_err(|_| ConfigurationError::store(kind))?;
    let env_json: Option<serde_json::Value> = row
        .try_get("env_json")
        .map_err(|_| ConfigurationError::store(kind))?;
    let headers_json: Option<serde_json::Value> = row
        .try_get("headers_json")
        .map_err(|_| ConfigurationError::store(kind))?;
    let transport = match transport_type.as_str() {
        "stdio" => McpTransport::Stdio {
            command: stored_string_list(command_json, kind)?,
            env: stored_map(env_json, kind)?,
        },
        "http" => McpTransport::Http {
            protocol: match protocol.as_deref() {
                Some(value) => McpHttpProtocol::parse(value)?,
                None => McpHttpProtocol::default(),
            },
            url: url.ok_or_else(|| ConfigurationError::store(kind))?,
            headers: stored_map(headers_json, kind)?,
        },
        "sandbox" => McpTransport::Sandbox {
            protocol: match protocol.as_deref() {
                Some(value) => McpHttpProtocol::parse(value)?,
                None => McpHttpProtocol::default(),
            },
            command: stored_string_list(command_json, kind)?,
            port: u16::try_from(port.ok_or_else(|| ConfigurationError::store(kind))?)
                .map_err(|_| ConfigurationError::store(kind))?,
            env: stored_map(env_json, kind)?,
        },
        _ => return Err(ConfigurationError::store(kind)),
    };
    let startup_timeout_secs: i64 = row
        .try_get("startup_timeout_secs")
        .map_err(|_| ConfigurationError::store(kind))?;
    let tool_timeout_secs: i64 = row
        .try_get("tool_timeout_secs")
        .map_err(|_| ConfigurationError::store(kind))?;
    Ok(McpServer {
        id,
        revision,
        replacement: McpServerReplace {
            display_name: row
                .try_get("display_name")
                .map_err(|_| ConfigurationError::store(kind))?,
            description: row
                .try_get("description")
                .map_err(|_| ConfigurationError::store(kind))?,
            transport,
            startup_timeout_secs: u64::try_from(startup_timeout_secs)
                .map_err(|_| ConfigurationError::store(kind))?,
            tool_timeout_secs: u64::try_from(tool_timeout_secs)
                .map_err(|_| ConfigurationError::store(kind))?,
        },
    })
}

fn environment_from_row(row: &sqlx::postgres::PgRow) -> Result<Environment, ConfigurationError> {
    let kind = ConfigurationKind::Environment;
    let id = environment_id(row.try_get("id").map_err(|_| ConfigurationError::store(kind))?)?;
    let revision = stored_revision(
        row.try_get("revision")
            .map_err(|_| ConfigurationError::store(kind))?,
        kind,
    )?;
    let memory: Option<String> = row
        .try_get("resources_memory")
        .map_err(|_| ConfigurationError::store(kind))?;
    let disk: Option<String> = row
        .try_get("resources_disk")
        .map_err(|_| ConfigurationError::store(kind))?;
    let auto_stop: Option<String> = row
        .try_get("lifecycle_auto_stop")
        .map_err(|_| ConfigurationError::store(kind))?;
    let network_mode: String = row
        .try_get("network_mode")
        .map_err(|_| ConfigurationError::store(kind))?;
    let dockerfile: Option<String> = row
        .try_get("image_dockerfile_inline")
        .map_err(|_| ConfigurationError::store(kind))?;
    let settings = EnvironmentSettings {
        provider: row
            .try_get("provider")
            .map_err(|_| ConfigurationError::store(kind))?,
        cwd: row
            .try_get("cwd")
            .map_err(|_| ConfigurationError::store(kind))?,
        image: ImageSettings {
            docker: row
                .try_get("image_docker")
                .map_err(|_| ConfigurationError::store(kind))?,
            dockerfile: dockerfile.map(|value| DockerfileSource::Inline { value }),
        },
        resources: ResourceSettings {
            cpu: row
                .try_get("resources_cpu")
                .map_err(|_| ConfigurationError::store(kind))?,
            memory: memory
                .as_deref()
                .map(Size::from_str)
                .transpose()
                .map_err(|_| ConfigurationError::store(kind))?,
            disk: disk
                .as_deref()
                .map(Size::from_str)
                .transpose()
                .map_err(|_| ConfigurationError::store(kind))?,
        },
        network: NetworkSettings {
            mode: NetworkMode::parse_stored(&network_mode)?,
            allow: stored_string_list(
                row.try_get("network_allow_json")
                    .map_err(|_| ConfigurationError::store(kind))?,
                kind,
            )?,
        },
        lifecycle: LifecycleSettings {
            preserve: row
                .try_get("lifecycle_preserve")
                .map_err(|_| ConfigurationError::store(kind))?,
            stop_on_terminal: row
                .try_get("lifecycle_stop_on_terminal")
                .map_err(|_| ConfigurationError::store(kind))?,
            auto_stop: auto_stop
                .as_deref()
                .map(Duration::parse_stored)
                .transpose()?,
        },
        labels: stored_map(
            row.try_get("labels_json")
                .map_err(|_| ConfigurationError::store(kind))?,
            kind,
        )?,
        env: stored_map(
            row.try_get("env_json")
                .map_err(|_| ConfigurationError::store(kind))?,
            kind,
        )?,
    };
    Ok(Environment {
        id,
        revision,
        settings,
    })
}

const MCP_COLUMNS: &str = "id, revision, display_name, description, transport_type, protocol, command_json, url, port, env_json, headers_json, startup_timeout_secs, tool_timeout_secs";

fn bind_mcp_write<'q>(
    mut query: sqlx::query::Query<'q, Postgres, sqlx::postgres::PgArguments>,
    scope: &Scope,
    id: &ConfigurationId,
    revision: &ConfigurationRevision,
    replacement: &'q McpServerReplace,
) -> Result<sqlx::query::Query<'q, Postgres, sqlx::postgres::PgArguments>, ConfigurationError> {
    let (transport_type, protocol, command_json, url, port, env_json, headers_json) =
        match &replacement.transport {
            McpTransport::Stdio { command, env } => (
                "stdio",
                None,
                Some(list_json(command)?),
                None,
                None,
                Some(map_json(env)?),
                None,
            ),
            McpTransport::Http {
                protocol,
                url,
                headers,
            } => (
                "http",
                Some(protocol.as_str()),
                None,
                Some(url.as_str()),
                None,
                None,
                Some(map_json(headers)?),
            ),
            McpTransport::Sandbox {
                protocol,
                command,
                port,
                env,
            } => (
                "sandbox",
                Some(protocol.as_str()),
                Some(list_json(command)?),
                None,
                Some(i32::from(*port)),
                Some(map_json(env)?),
                None,
            ),
        };
    query = query
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(id.as_str())
        .bind(revision.as_str())
        .bind(&replacement.display_name)
        .bind(&replacement.description)
        .bind(transport_type)
        .bind(protocol)
        .bind(command_json)
        .bind(url)
        .bind(port)
        .bind(env_json)
        .bind(headers_json)
        .bind(i64::try_from(replacement.startup_timeout_secs).map_err(|_| {
            ConfigurationError::Validation(format!(
                "mcp server startup_timeout_secs value {} exceeds the signed 64-bit range",
                replacement.startup_timeout_secs
            ))
        })?)
        .bind(i64::try_from(replacement.tool_timeout_secs).map_err(|_| {
            ConfigurationError::Validation(format!(
                "mcp server tool_timeout_secs value {} exceeds the signed 64-bit range",
                replacement.tool_timeout_secs
            ))
        })?);
    Ok(query)
}

impl McpServerStore for PgConfigurationStore {
    fn list(&self, scope: Scope) -> BoxFuture<Result<Vec<McpServer>, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let rows = sqlx::query(&format!(
                "SELECT {MCP_COLUMNS} FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 ORDER BY id"
            ))
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .fetch_all(&store.pool)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            rows.iter().map(mcp_from_row).collect()
        })
    }

    fn get(
        &self,
        scope: Scope,
        id: ConfigurationId,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let row = sqlx::query(&format!(
                "SELECT {MCP_COLUMNS} FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 AND id = $3"
            ))
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .bind(id.as_str())
            .fetch_optional(&store.pool)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?
            .ok_or_else(|| ConfigurationError::NotFound {
                kind: ConfigurationKind::McpServer,
                id: id.clone(),
            })?;
            mcp_from_row(&row)
        })
    }

    fn create(
        &self,
        scope: Scope,
        id: ConfigurationId,
        draft: McpServerReplace,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let revision = mcp_revision(&draft)?;
            let query = bind_mcp_write(
                sqlx::query(
                    "INSERT INTO scarlett_api_mcp_servers (org_id, project_id, id, revision, display_name, description, transport_type, protocol, command_json, url, port, env_json, headers_json, startup_timeout_secs, tool_timeout_secs) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) ON CONFLICT (org_id, project_id, id) DO NOTHING",
                ),
                &scope,
                &id,
                &revision,
                &draft,
            )?;
            let result = query
                .execute(&store.pool)
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            if result.rows_affected() == 0 {
                return Err(ConfigurationError::AlreadyExists {
                    kind: ConfigurationKind::McpServer,
                    id,
                });
            }
            Ok(McpServer {
                id,
                revision,
                replacement: draft,
            })
        })
    }

    fn replace(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
        replacement: McpServerReplace,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let revision = mcp_revision(&replacement)?;
            let mut transaction = store
                .pool
                .begin()
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            let query = bind_mcp_write(
                sqlx::query(
                    "WITH locked AS (SELECT revision FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE), mutated AS (UPDATE scarlett_api_mcp_servers SET revision = $4, display_name = $5, description = $6, transport_type = $7, protocol = $8, command_json = $9, url = $10, port = $11, env_json = $12, headers_json = $13, startup_timeout_secs = $14, tool_timeout_secs = $15, updated_at = now() WHERE org_id = $1 AND project_id = $2 AND id = $3 AND revision = $16 AND EXISTS (SELECT 1 FROM locked WHERE locked.revision = $16) RETURNING id) SELECT EXISTS (SELECT 1 FROM mutated) AS changed, (SELECT revision FROM locked) AS actual_revision",
                ),
                &scope,
                &id,
                &revision,
                &replacement,
            )?
            .bind(expected.as_str());
            let row = query
                .fetch_one(&mut *transaction)
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            let outcome = CasOutcome {
                changed: row
                    .try_get("changed")
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?,
                actual_revision: row
                    .try_get("actual_revision")
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?,
            };
            if !outcome.changed {
                transaction
                    .rollback()
                    .await
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
                return Err(cas_error(ConfigurationKind::McpServer, &id, outcome));
            }
            transaction
                .commit()
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            Ok(McpServer {
                id,
                revision,
                replacement,
            })
        })
    }

    fn delete(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
    ) -> BoxFuture<Result<(), ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let row = sqlx::query(
                "WITH locked AS (SELECT revision FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE), mutated AS (DELETE FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 AND id = $3 AND revision = $4 AND EXISTS (SELECT 1 FROM locked WHERE locked.revision = $4) RETURNING id) SELECT EXISTS (SELECT 1 FROM mutated) AS changed, (SELECT revision FROM locked) AS actual_revision",
            )
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .bind(id.as_str())
            .bind(expected.as_str())
            .fetch_one(&store.pool)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            let outcome = CasOutcome {
                changed: row
                    .try_get("changed")
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?,
                actual_revision: row
                    .try_get("actual_revision")
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?,
            };
            if outcome.changed {
                Ok(())
            } else {
                Err(cas_error(ConfigurationKind::McpServer, &id, outcome))
            }
        })
    }
}

// CHUNK6
