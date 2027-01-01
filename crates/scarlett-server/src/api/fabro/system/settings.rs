use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;

pub trait SettingsProvider: Send + Sync {
    fn settings(&self) -> ServerSettings;
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ServerSettings {
    pub server: ServerNamespace,
    #[serde(skip)]
    pub sandbox_provider: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ServerNamespace {
    pub listen: ServerListenSettings,
    pub api: ServerApiSettings,
    pub web: ServerWebSettings,
    pub auth: ServerAuthSettings,
    pub sandbox: ServerSandboxSettings,
    pub storage: ServerStorageSettings,
    pub artifacts: ServerArtifactsSettings,
    pub scheduler: ServerSchedulerSettings,
    pub logging: ServerLoggingSettings,
    pub integrations: ServerIntegrationsSettings,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ServerListenSettings {
    Tcp { address: String },
    Unix { path: String },
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ServerApiSettings {
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ServerWebSettings {
    pub enabled: bool,
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ServerAuthSettings {
    pub methods: Vec<ServerAuthMethod>,
    pub github: ServerAuthGithubSettings,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ServerAuthMethod {
    DevToken,
    Github,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ServerAuthGithubSettings {
    pub allowed_usernames: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ServerSandboxSettings {
    pub providers: BTreeMap<String, ServerSandboxProviderSettings>,
    pub host_processes: ServerHostProcessesSettings,
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct ServerHostProcessesSettings {
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ServerSandboxProviderSettings {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<SandboxPluginSettings>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct SandboxPluginSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub dev: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inherit_env: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ServerStorageSettings {
    pub root: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ServerArtifactsSettings {
    pub prefix: String,
    pub store: ObjectStoreSettings,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ObjectStoreSettings {
    Local {
        root: String,
    },
    S3 {
        bucket: String,
        region: String,
        endpoint: Option<String>,
        path_style: bool,
    },
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ServerSchedulerSettings {
    pub max_concurrent_runs: usize,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ServerLoggingSettings {
    pub level: Option<String>,
    pub destination: LogDestination,
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogDestination {
    #[default]
    File,
    Stdout,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ServerIntegrationsSettings {
    pub github: GithubIntegrationSettings,
    pub slack: SlackIntegrationSettings,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct GithubIntegrationSettings {
    pub enabled: bool,
    pub strategy: GithubIntegrationStrategy,
    pub app_id: Option<String>,
    pub client_id: Option<String>,
    pub slug: Option<String>,
    pub webhooks: Option<IntegrationWebhooksSettings>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GithubIntegrationStrategy {
    #[default]
    Token,
    App,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SlackIntegrationSettings {
    pub enabled: bool,
    pub default_channel: Option<String>,
}

impl Default for SlackIntegrationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            default_channel: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct IntegrationWebhooksSettings {
    pub strategy: Option<WebhookStrategy>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WebhookStrategy {
    TailscaleFunnel,
    ServerUrl,
}

impl ServerSettings {
    pub fn redacted(mut self) -> Self {
        for provider in self.server.sandbox.providers.values_mut() {
            if let Some(plugin) = provider.plugin.as_mut() {
                for value in plugin.env.values_mut() {
                    *value = "[redacted]".to_owned();
                }
            }
        }
        self
    }
}

#[derive(Clone)]
pub struct StaticSettings(pub ServerSettings);

impl SettingsProvider for StaticSettings {
    fn settings(&self) -> ServerSettings {
        self.0.clone()
    }
}

pub fn settings_provider(settings: ServerSettings) -> Arc<dyn SettingsProvider> {
    Arc::new(StaticSettings(settings))
}
