use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use thiserror::Error;

#[path = "configuration_http.rs"]
pub mod configuration_http;
#[path = "configuration_service.rs"]
mod configuration_service;
#[path = "configuration_store.rs"]
mod configuration_store;
#[path = "configuration_validation.rs"]
mod configuration_validation;

#[cfg(test)]
#[path = "configuration-db-tests.rs"]
mod configuration_db_tests;
#[cfg(test)]
#[path = "configuration-tests.rs"]
mod configuration_tests;

pub use crate::units::contract::ProjectScope as Scope;
pub use configuration_service::ConfigurationService;
pub(super) use configuration_store::lock_environment_for_automation_reference_check;
pub(crate) use configuration_store::seed_default_environment;
pub use configuration_store::{EnvironmentStore, McpServerStore, PgConfigurationStore};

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
    #[error("invalid {kind} id: {kind} id {value:?} must match [a-z0-9][a-z0-9-]{{0,62}}", kind = .kind.noun())]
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
    #[error("run.environment.id: invalid value - unknown environment: {0}")]
    RunEnvironment(String),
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

    pub fn parse_for(kind: ConfigurationKind, value: &str) -> Result<Self, ConfigurationError> {
        value.parse().map_err(|_| {
            ConfigurationError::Validation(format!("invalid {} revision: {value:?}", kind.noun()))
        })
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
        #[serde(deserialize_with = "deserialize_port")]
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
        if trimmed.is_empty() {
            return Err(ConfigurationError::Validation(
                "size value is empty".to_owned(),
            ));
        }
        if trimmed.contains('.') {
            return Err(ConfigurationError::Validation(format!(
                "size {value:?}: fractional values are not supported in the first pass"
            )));
        }
        let split = trimmed
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(trimmed.len());
        if split == 0 {
            return Err(ConfigurationError::Validation(format!(
                "size {value:?}: numeric portion is not a non-negative integer"
            )));
        }
        let number = trimmed[..split].parse::<u64>().map_err(|_| {
            ConfigurationError::Validation(format!(
                "size {value:?}: numeric portion is not a non-negative integer"
            ))
        })?;
        let multiplier = match trimmed[split..].trim() {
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
                    "size {value:?}: unknown unit {unit:?} (expected one of B, KB, MB, GB, TB, KiB, MiB, GiB, TiB)"
                )));
            }
        };
        number.checked_mul(multiplier).map(Self).ok_or_else(|| {
            ConfigurationError::Validation(format!("size {value:?}: value overflows u64 bytes"))
        })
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
            Repr::Integer(value) => Ok(Self(value.saturating_mul(1_000_000_000))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Duration(std::time::Duration);

impl Duration {
    pub fn as_millis(self) -> u64 {
        u64::try_from(self.0.as_millis()).unwrap_or(u64::MAX)
    }
}

impl fmt::Display for Duration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let milliseconds = self.0.as_millis();
        if milliseconds == 0 {
            return formatter.write_str("0s");
        }
        for (unit, suffix) in [
            (86_400_000, "d"),
            (3_600_000, "h"),
            (60_000, "m"),
            (1_000, "s"),
        ] {
            if milliseconds.is_multiple_of(unit) {
                return write!(formatter, "{}{suffix}", milliseconds / unit);
            }
        }
        write!(formatter, "{milliseconds}ms")
    }
}

impl FromStr for Duration {
    type Err = ConfigurationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(ConfigurationError::Validation(
                "duration value is empty".to_owned(),
            ));
        }
        let split = trimmed
            .find(|character: char| !character.is_ascii_digit())
            .filter(|split| *split != 0)
            .ok_or_else(|| {
                ConfigurationError::Validation(format!(
                    "duration {value:?}: missing unit suffix (expected one of ms, s, m, h, d)"
                ))
            })?;
        let number = trimmed[..split].parse::<u64>().map_err(|_| {
            ConfigurationError::Validation(format!(
                "duration {value:?}: numeric portion is not a non-negative integer"
            ))
        })?;
        if trimmed[split..].bytes().any(|byte| byte.is_ascii_digit()) {
            return Err(ConfigurationError::Validation(format!(
                "duration {value:?}: composed values like 1h30m are not supported; use the smallest needed unit instead"
            )));
        }
        let duration = match &trimmed[split..] {
            "ms" => std::time::Duration::from_millis(number),
            "s" => std::time::Duration::from_secs(number),
            "m" => std::time::Duration::from_secs(number.saturating_mul(60)),
            "h" => std::time::Duration::from_secs(number.saturating_mul(3_600)),
            "d" => std::time::Duration::from_secs(number.saturating_mul(86_400)),
            unit => {
                return Err(ConfigurationError::Validation(format!(
                    "duration {value:?}: unknown unit {unit:?} (expected one of ms, s, m, h, d)"
                )));
            }
        };
        Ok(Self(duration))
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

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DockerfileSource {
    Inline { value: String },
    Path { path: serde_json::Value },
}

impl<'de> Deserialize<'de> for DockerfileSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
        enum Tagged {
            Inline { value: String },
            Path { path: serde_json::Value },
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Input {
            Legacy(String),
            Tagged(Tagged),
        }
        Ok(match Input::deserialize(deserializer)? {
            Input::Legacy(value) | Input::Tagged(Tagged::Inline { value }) => {
                Self::Inline { value }
            }
            Input::Tagged(Tagged::Path { path }) => Self::Path { path },
        })
    }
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
    #[serde(deserialize_with = "deserialize_provider")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_local: bool,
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
    #[serde(deserialize_with = "deserialize_provider")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_local: bool,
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
            allow_local: self.allow_local,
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

fn deserialize_port<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u16, D::Error> {
    let port = u16::deserialize(deserializer)?;
    if port == 0 {
        return Err(serde::de::Error::custom("port must be between 1 and 65535"));
    }
    Ok(port)
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn normalize_provider(value: &str) -> Result<String, String> {
    let raw = value;
    let value = raw.trim().to_ascii_lowercase();
    let reason = if value.is_empty() {
        Some("must not be empty")
    } else if value.len() > 64 {
        Some("exceeds 64 bytes")
    } else if !value
        .bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        || value.starts_with('-')
        || value.ends_with('-')
    {
        Some("must be lowercase ASCII letters, digits, and interior hyphens")
    } else {
        None
    };
    reason.map_or(Ok(value), |reason| {
        Err(format!("invalid sandbox provider kind {raw:?}: {reason}"))
    })
}

fn deserialize_provider<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    normalize_provider(&String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunDefaults {
    pub environments: Vec<Environment>,
    pub mcp_servers: Vec<McpServer>,
}

impl RunDefaults {
    pub fn environment(&self, id: &str) -> Result<&Environment, ConfigurationError> {
        let id = ConfigurationId::new(ConfigurationKind::Environment, id)?;
        self.environments
            .iter()
            .find(|environment| environment.id == id)
            .ok_or(ConfigurationError::NotFound {
                kind: ConfigurationKind::Environment,
                id,
            })
    }

    pub fn mcp_server(&self, id: &str) -> Result<&McpServer, ConfigurationError> {
        let id = ConfigurationId::new(ConfigurationKind::McpServer, id)?;
        self.mcp_servers
            .iter()
            .find(|server| server.id == id)
            .ok_or(ConfigurationError::NotFound {
                kind: ConfigurationKind::McpServer,
                id,
            })
    }
}

pub trait HostProcessPolicy: Send + Sync {
    fn enabled(&self) -> bool;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SettingsHostProcessPolicy {
    enabled: bool,
    local_enabled: bool,
}

impl SettingsHostProcessPolicy {
    pub fn from_environment() -> Self {
        let path = std::env::var_os("SCARLETT_RUN_API_SETTINGS")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| std::path::PathBuf::from(home).join(".run_api/settings.toml"))
            });
        path.and_then(|path| std::fs::read_to_string(path).ok())
            .map(|source| Self::from_source(&source))
            .unwrap_or_default()
    }

    pub fn from_source(source: &str) -> Self {
        let Ok(settings) = toml::from_str::<toml::Value>(source) else {
            return Self::default();
        };
        let sandbox = settings
            .get("server")
            .and_then(|server| server.get("sandbox"));
        let enabled = sandbox
            .and_then(|sandbox| sandbox.get("host_processes"))
            .and_then(|host_processes| host_processes.get("enabled"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
        let local_enabled = sandbox
            .and_then(|sandbox| sandbox.get("providers"))
            .and_then(|providers| providers.get("local"))
            .and_then(|local| local.get("enabled"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
        Self {
            enabled,
            local_enabled,
        }
    }

    pub fn local_provider_enabled(&self) -> bool {
        self.local_enabled
    }
}

impl HostProcessPolicy for SettingsHostProcessPolicy {
    fn enabled(&self) -> bool {
        self.enabled
    }
}
