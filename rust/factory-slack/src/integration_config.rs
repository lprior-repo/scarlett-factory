//! The configuration decisions of `SlackIntegration` (`integrations/slack/integration.js`):
//! the constructor's required-credential checks, the merged tool settings, the
//! OIDC gate shared by `routes()` and `diagnostics()`, the status object, and
//! the `repoBackedSessions` flag `channels()` sets.
//!
//! The Chat SDK channels, the connect routes, the agent tools, and the output
//! processor are wiring to other slices and are not ported here.

use serde_json::Value;

use crate::tool_settings::{
    SlackToolSettings, default_slack_tool_settings, parse_slack_tool_settings,
};

/// The Slack transport. Mirrors the `mode` values the integration accepts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Webhook,
    Socket,
}

/// The integration config. Each credential is `None` when unset; JS
/// truthiness applies (an empty string counts as unset).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlackIntegrationConfig {
    pub mode: Mode,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub signing_secret: Option<String>,
    pub app_token: Option<String>,
    pub bot_token: Option<String>,
    pub oidc_redirect_base_url: Option<String>,
    /// The granted tool settings object, merged over the defaults.
    pub tools: Option<Value>,
}

/// Why the constructor refuses the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    SigningSecretRequired,
    AppTokenRequired,
    BotTokenRequired,
    /// The merged tool settings fail the schema.
    InvalidTools,
}

/// The `diagnostics()` status object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Diagnostics {
    pub configured: bool,
    pub bot_token_configured: bool,
    pub oidc_configured: bool,
    pub repo_backed_sessions: bool,
}

/// JS truthiness for an optional string: unset and empty are both falsy.
fn truthy(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|text| !text.is_empty())
}

/// The OIDC connect flow is offered only with a client id, a client secret,
/// and a redirect base URL (`routes()` and `diagnostics()`).
pub fn oidc_configured(config: &SlackIntegrationConfig) -> bool {
    truthy(&config.client_id)
        && truthy(&config.client_secret)
        && truthy(&config.oidc_redirect_base_url)
}

/// `Object.entries(value)` as the JS spread sees it: an object's own entries,
/// a string's or array's indexed elements, and nothing for other values.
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

/// The tool settings: `Object.entries(tools ?? {})` spread over the defaults,
/// then validated by the schema. The schema strips unknown keys, so indexed
/// keys from a string or array are ignored, not rejected.
pub fn resolve_tool_settings(granted: Option<&Value>) -> Result<SlackToolSettings, ConfigError> {
    let mut merged = default_slack_tool_settings().to_json();
    if let (Some(granted), Some(object)) = (granted, merged.as_object_mut()) {
        for (key, value) in js_entries(granted) {
            object.insert(key, value);
        }
    }
    parse_slack_tool_settings(&merged).ok_or(ConfigError::InvalidTools)
}

/// The constructor's checks, in the order the JS makes them, then the tool
/// settings. Returns the validated tool settings on success.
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

/// The `diagnostics()` object. `repo_backed_sessions` is the flag `channels()`
/// records (see [`repo_backed_sessions`]).
pub fn diagnostics(config: &SlackIntegrationConfig, repo_backed_sessions: bool) -> Diagnostics {
    Diagnostics {
        configured: true,
        bot_token_configured: truthy(&config.bot_token),
        oidc_configured: oidc_configured(config),
        repo_backed_sessions,
    }
}

/// `channels()`: `sourceControls ?? (sourceControlOwner ? [owner] : [])`, and
/// the flag is set when that list is non-empty. `source_controls` is the
/// length of the `sourceControls` array, or `None` when it is absent.
pub fn repo_backed_sessions(source_controls: Option<usize>, owner_present: bool) -> bool {
    source_controls.unwrap_or(usize::from(owner_present)) > 0
}
