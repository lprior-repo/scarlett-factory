use serde_json::Value;

use crate::slack::tool_settings::{
    SlackToolSettings, default_slack_tool_settings, parse_slack_tool_settings,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Webhook,
    Socket,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct SlackIntegrationConfig {
    pub mode: Mode,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub signing_secret: Option<String>,
    pub app_token: Option<String>,
    pub bot_token: Option<String>,
    pub oidc_redirect_base_url: Option<String>,
    pub tools: Option<Value>,
}

impl std::fmt::Debug for SlackIntegrationConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlackIntegrationConfig")
            .field("mode", &self.mode)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[redacted]"),
            )
            .field(
                "signing_secret",
                &self.signing_secret.as_ref().map(|_| "[redacted]"),
            )
            .field("app_token", &self.app_token.as_ref().map(|_| "[redacted]"))
            .field("bot_token", &self.bot_token.as_ref().map(|_| "[redacted]"))
            .field("oidc_redirect_base_url", &self.oidc_redirect_base_url)
            .field("tools", &self.tools)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    SigningSecretRequired,
    AppTokenRequired,
    BotTokenRequired,
    InvalidTools,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Diagnostics {
    pub configured: bool,
    pub bot_token_configured: bool,
    pub oidc_configured: bool,
    pub repo_backed_sessions: bool,
}

fn truthy(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|text| !text.is_empty())
}

pub fn oidc_configured(config: &SlackIntegrationConfig) -> bool {
    truthy(&config.client_id)
        && truthy(&config.client_secret)
        && truthy(&config.oidc_redirect_base_url)
}

fn js_entries(value: &Value) -> Vec<(String, Value)> {
    match value {
        Value::Object(object) => object
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item.clone()))
            .collect(),
        Value::String(text) => text
            .chars()
            .enumerate()
            .map(|(index, ch)| (index.to_string(), Value::String(ch.to_string())))
            .collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) => Vec::new(),
    }
}

pub fn resolve_tool_settings(granted: Option<&Value>) -> Result<SlackToolSettings, ConfigError> {
    let mut merged = default_slack_tool_settings().to_json();
    if let (Some(granted), Some(object)) = (granted, merged.as_object_mut()) {
        for (key, value) in js_entries(granted) {
            object.insert(key, value);
        }
    }
    parse_slack_tool_settings(&merged).ok_or(ConfigError::InvalidTools)
}

pub fn validate_config(config: &SlackIntegrationConfig) -> Result<SlackToolSettings, ConfigError> {
    match config.mode {
        Mode::Webhook => {
            if !truthy(&config.signing_secret) {
                return Err(ConfigError::SigningSecretRequired);
            }
        }
        Mode::Socket => {
            if !truthy(&config.app_token) {
                return Err(ConfigError::AppTokenRequired);
            }
            if !truthy(&config.bot_token) {
                return Err(ConfigError::BotTokenRequired);
            }
        }
    }
    resolve_tool_settings(config.tools.as_ref())
}

pub fn diagnostics(config: &SlackIntegrationConfig, repo_backed_sessions: bool) -> Diagnostics {
    Diagnostics {
        configured: true,
        bot_token_configured: truthy(&config.bot_token),
        oidc_configured: oidc_configured(config),
        repo_backed_sessions,
    }
}

pub fn repo_backed_sessions(source_controls: Option<usize>, owner_present: bool) -> bool {
    source_controls.unwrap_or(usize::from(owner_present)) > 0
}
