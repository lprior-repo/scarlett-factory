use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::config::{
    MASTRA_GATEWAY_PROVIDER, StoredOmRecord, auth_provider_id, read_stored_om_config,
};
use super::local_credentials::LocalCredentials;
use super::tenant_access::{CredentialScope, TenantAccess, TenantCredential};

pub const MEMORY_SETTINGS_UNAVAILABLE_MESSAGE: &str = "Memory settings storage is unavailable — the app database is not configured or failed to start.";
pub(super) const MASTRA_PROVIDER: &str = "mastra";
pub(super) const FIXED_ACCESS_PROVIDERS: [&str; 6] = [
    "anthropic",
    "openai",
    "cerebras",
    "google",
    "deepseek",
    "github-copilot",
];
pub const LOCAL_ORG: &str = "local";
const LOCAL_USER: &str = "local";

pub trait OmSettingsStore {
    fn ensure_ready(&self) -> Result<(), String>;
    fn get(&self, org_id: &str, user_id: &str) -> Result<Option<Value>, String>;
    fn patch(&self, org_id: &str, user_id: &str, patch: Map<String, Value>) -> Result<(), String>;
}

pub struct CatalogModel {
    pub provider: String,
    pub has_api_key: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthState {
    Disabled,
    EnabledNoTenant,
    EnabledTenant(TenantIdentity),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenantIdentity {
    pub org_id: Option<String>,
    pub user_id: String,
}

impl TenantIdentity {
    fn org(&self) -> String {
        match &self.org_id {
            Some(org) => org.clone(),
            None => format!("user:{}", self.user_id),
        }
    }
}

pub struct OmConfigPorts<'a> {
    pub store: Option<&'a dyn OmSettingsStore>,
    pub auth: AuthState,
    pub catalog: &'a [CatalogModel],
    pub gateway_key: bool,
    pub custom_providers: &'a [String],
    pub session_model: &'a dyn Fn(&str) -> Option<String>,
    pub factory_default: Option<String>,
    pub mode_default: Option<String>,
    pub local: &'a dyn LocalCredentials,
    pub tenant_credentials: &'a [TenantCredential],
    pub deployment_providers: &'a [String],
    pub tenant_gateway_models: &'a [CatalogModel],
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Json { status: u16, body: Value },
    Threw(&'static str),
    TenantPathRequired(&'static str),
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct OmAddress {
    pub session_id: Option<String>,
    pub thread_id: Option<String>,
    pub resource_id: Option<String>,
    pub factory_id: Option<String>,
}

impl OmAddress {
    pub fn from_object(fields: Option<&Map<String, Value>>) -> Self {
        let text = |key: &str| {
            fields
                .and_then(|f| f.get(key))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        Self {
            session_id: text("sessionId"),
            thread_id: text("threadId"),
            resource_id: text("resourceId"),
            factory_id: text("factoryId"),
        }
    }

    pub fn factory(&self) -> Option<&str> {
        self.factory_id.as_deref().filter(|id| !id.is_empty())
    }

    pub fn validate_session_context(&self) -> Result<(), Outcome> {
        if let Some(thread) = self.thread_id.as_deref() {
            let nonblank = |s: &str| !js_trim(s).is_empty();
            if !self.session_id.as_deref().is_some_and(nonblank)
                || !nonblank(thread)
                || self.resource_id.as_deref().is_some_and(|s| !nonblank(s))
            {
                return Err(invalid_session_context());
            }
        }
        Ok(())
    }
}

pub fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'))
}

pub fn json_error(status: u16, message: impl Into<String>) -> Outcome {
    Outcome::Json {
        status,
        body: json!({ "error": message.into() }),
    }
}

pub fn invalid_session_context() -> Outcome {
    json_error(400, "invalid_session_context")
}

pub fn unavailable_settings() -> Outcome {
    Outcome::Json {
        status: 503,
        body: json!({
            "error": "memory_settings_unavailable",
            "message": MEMORY_SETTINGS_UNAVAILABLE_MESSAGE,
        }),
    }
}

pub fn settings_row<'a>(
    ports: &OmConfigPorts<'a>,
    addr: &OmAddress,
) -> Result<(&'a dyn OmSettingsStore, String, String), Outcome> {
    let (org, user) = match &ports.auth {
        AuthState::Disabled => (
            LOCAL_ORG.to_owned(),
            match addr.factory() {
                Some(id) => format!("factory-project:{id}"),
                None => LOCAL_USER.to_owned(),
            },
        ),
        AuthState::EnabledNoTenant => return Err(json_error(401, "unauthorized")),
        AuthState::EnabledTenant(_) if addr.factory().is_some() => {
            return Err(Outcome::TenantPathRequired("tenant factory settings"));
        }
        AuthState::EnabledTenant(tenant) => (tenant.org(), tenant.user_id.clone()),
    };
    let store = ports.store.ok_or_else(unavailable_settings)?;
    store.ensure_ready().map_err(|_| unavailable_settings())?;
    Ok((store, org, user))
}

pub fn available_providers(
    ports: &OmConfigPorts<'_>,
    addr: &OmAddress,
) -> Result<HashSet<String>, Outcome> {
    addr.validate_session_context()?;
    if addr.thread_id.is_some() && matches!(ports.auth, AuthState::EnabledTenant(_)) {
        return Err(Outcome::TenantPathRequired(
            "session plus thread model context",
        ));
    }
    let mut available = match &ports.auth {
        AuthState::EnabledTenant(_) => {
            if addr.factory().is_some() {
                return Err(Outcome::TenantPathRequired("tenant factory model context"));
            }
            tenant_providers(ports)
        }
        AuthState::Disabled | AuthState::EnabledNoTenant => local_providers(ports),
    };
    if available.contains(MASTRA_PROVIDER) || ports.gateway_key {
        available.insert(MASTRA_GATEWAY_PROVIDER.to_owned());
    }
    available.extend(ports.custom_providers.iter().cloned());
    Ok(available)
}

fn local_providers(ports: &OmConfigPorts<'_>) -> HashSet<String> {
    let keyed: HashSet<&str> = ports
        .catalog
        .iter()
        .filter(|model| model.has_api_key)
        .map(|model| model.provider.as_str())
        .collect();
    FIXED_ACCESS_PROVIDERS
        .into_iter()
        .chain(ports.catalog.iter().map(|model| model.provider.as_str()))
        .filter(|provider| keyed.contains(provider) || local_access(ports.local, provider))
        .map(str::to_owned)
        .collect()
}

fn tenant_providers(ports: &OmConfigPorts<'_>) -> HashSet<String> {
    TenantAccess {
        records: ports
            .tenant_credentials
            .iter()
            .filter(|record| record.scope == CredentialScope::User)
            .collect(),
        deployment_providers: ports.deployment_providers,
        catalog: ports.catalog,
        gateway_models: ports.tenant_gateway_models,
        gateway_key: ports.gateway_key,
    }
    .reachable_providers()
}

fn local_access(local: &dyn LocalCredentials, provider: &str) -> bool {
    local.oauth(auth_provider_id(provider))
        || local.stored_api_key(provider)
        || local.direct_api_key(provider)
}

fn session_model(ports: &OmConfigPorts<'_>, addr: &OmAddress) -> Option<String> {
    let session = addr.session_id.as_deref().filter(|id| !id.is_empty())?;
    (ports.session_model)(session).filter(|model| !model.is_empty())
}

fn fallback_model(ports: &OmConfigPorts<'_>, addr: &OmAddress) -> Option<String> {
    if addr.factory().is_some() {
        ports.factory_default.clone()
    } else {
        ports.mode_default.clone()
    }
}

pub fn config_for(
    ports: &OmConfigPorts<'_>,
    addr: &OmAddress,
    record: Option<&Value>,
    available: &HashSet<String>,
) -> Value {
    let session = session_model(ports, addr);
    let source = if session.is_some() {
        "live-session"
    } else {
        "configured-default"
    };
    let current = session.or_else(|| fallback_model(ports, addr));
    read_stored_om_config(
        &StoredOmRecord::from_json(record),
        current.as_deref(),
        source,
        available,
    )
}

pub fn internal_error(message: String) -> Outcome {
    json_error(500, message)
}

pub fn get_om_config(ports: &OmConfigPorts<'_>, addr: &OmAddress) -> Outcome {
    let (store, org, user) = match settings_row(ports, addr) {
        Ok(row) => row,
        Err(outcome) => return outcome,
    };
    let record = match store.get(&org, &user) {
        Ok(record) => record,
        Err(message) => return internal_error(message),
    };
    let available = match available_providers(ports, addr) {
        Ok(available) => available,
        Err(outcome) => return outcome,
    };
    Outcome::Json {
        status: 200,
        body: json!({ "config": config_for(ports, addr, record.as_ref(), &available) }),
    }
}
