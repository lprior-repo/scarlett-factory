//! Port of the observational-memory config read route `GET /web/config/om` in
//! `@mastra/factory` `routes/config.js`, plus the memory-settings and response-context
//! resolution the write routes share. This is the local path: no tenant, so provider
//! availability comes from the local catalog and the stored row is the caller's `local` row
//! (or the factory project's settings row when `factoryId` is given).

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::config::{
    MASTRA_GATEWAY_PROVIDER, StoredOmRecord, auth_provider_id, read_stored_om_config,
};
use super::local_credentials::LocalCredentials;

pub const MEMORY_SETTINGS_UNAVAILABLE_MESSAGE: &str = "Memory settings storage is unavailable — the app database is not configured or failed to start.";
const MASTRA_PROVIDER: &str = "mastra";
/// Providers whose access `accessLevel` checks regardless of the catalog.
const FIXED_ACCESS_PROVIDERS: [&str; 6] = [
    "anthropic",
    "openai",
    "cerebras",
    "google",
    "deepseek",
    "github-copilot",
];
pub const LOCAL_ORG: &str = "local";
const LOCAL_USER: &str = "local";

/// The memory-settings table. `ensure_ready` failing and any later failure map to the
/// unavailable (503) response or to a 500 carrying the error message, as the original does.
pub trait OmSettingsStore {
    fn ensure_ready(&self) -> Result<(), String>;
    fn get(&self, org_id: &str, user_id: &str) -> Result<Option<Value>, String>;
    fn patch(&self, org_id: &str, user_id: &str, patch: Map<String, Value>) -> Result<(), String>;
}

/// One catalog entry as availability sees it: its provider and whether it has a key.
pub struct CatalogModel {
    pub provider: String,
    pub has_api_key: bool,
}

/// Whether the request is authenticated, and whether its tenant is one this local port can serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthState {
    Disabled,
    EnabledNoTenant,
    /// Tenant-scoped settings and model resolution, which this port does not model.
    EnabledTenant,
}

/// The collaborators a request reads. `store: None` is an absent settings store.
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
}

/// What a route returned, or that the handler threw (the original's uncaught exception).
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Json {
        status: u16,
        body: Value,
    },
    Threw(&'static str),
    /// A session plus thread address needs the tenant-scoped session model resolution,
    /// which this local path does not port.
    TenantPathRequired(&'static str),
}

/// Address fields. `None` is absent; `Some("")` is present but empty.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct OmAddress {
    pub session_id: Option<String>,
    pub thread_id: Option<String>,
    pub resource_id: Option<String>,
    pub factory_id: Option<String>,
}

impl OmAddress {
    /// The address fields of a PUT body. Only string values count, as the dist's `typeof` checks do.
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

    /// The factory project id, where an empty value counts as absent.
    pub fn factory(&self) -> Option<&str> {
        self.factory_id.as_deref().filter(|id| !id.is_empty())
    }
}

/// `String.prototype.trim`: strips JS whitespace and line terminators, plus U+FEFF, and not U+0085 (both differ from Rust's `trim`).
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

/// `resolveMemorySettingsContext` without a tenant: the settings store and the user row.
pub fn settings_row<'a>(
    ports: &OmConfigPorts<'a>,
    addr: &OmAddress,
) -> Result<(&'a dyn OmSettingsStore, String), Outcome> {
    match ports.auth {
        AuthState::Disabled => {}
        AuthState::EnabledNoTenant => return Err(json_error(401, "unauthorized")),
        AuthState::EnabledTenant => {
            return Err(Outcome::TenantPathRequired("tenant-scoped settings"));
        }
    }
    let store = ports.store.ok_or_else(unavailable_settings)?;
    store.ensure_ready().map_err(|_| unavailable_settings())?;
    let user = match addr.factory() {
        Some(id) => format!("factory-project:{id}"),
        None => LOCAL_USER.to_owned(),
    };
    Ok((store, user))
}

/// `resolveOMResponseContext` without a tenant: providers the local catalog can use.
pub fn available_providers(
    ports: &OmConfigPorts<'_>,
    addr: &OmAddress,
) -> Result<HashSet<String>, Outcome> {
    if let Some(thread) = addr.thread_id.as_deref() {
        let Some(session) = addr.session_id.as_deref() else {
            return Err(invalid_session_context());
        };
        let blank = |s: &str| js_trim(s).is_empty();
        let resource_blank = addr.resource_id.as_deref().is_some_and(blank);
        if blank(session) || blank(thread) || resource_blank {
            return Err(invalid_session_context());
        }
        return Err(Outcome::TenantPathRequired(
            "session plus thread model context",
        ));
    }
    let keyed: HashSet<&str> = ports
        .catalog
        .iter()
        .filter(|model| model.has_api_key)
        .map(|model| model.provider.as_str())
        .collect();
    let candidates = FIXED_ACCESS_PROVIDERS
        .into_iter()
        .chain(ports.catalog.iter().map(|model| model.provider.as_str()));
    let mut available: HashSet<String> = candidates
        .filter(|provider| keyed.contains(provider) || local_access(ports.local, provider))
        .map(str::to_owned)
        .collect();
    if available.contains(MASTRA_PROVIDER) || ports.gateway_key {
        available.insert(MASTRA_GATEWAY_PROVIDER.to_owned());
    }
    available.extend(ports.custom_providers.iter().cloned());
    Ok(available)
}

/// `accessLevel` without a tenant: a credential the local auth storage holds for the provider.
fn local_access(local: &dyn LocalCredentials, provider: &str) -> bool {
    local.oauth(auth_provider_id(provider))
        || local.stored_api_key(provider)
        || local.direct_api_key(provider)
}

/// The session's live model, read only for a non-empty session id.
fn session_model(ports: &OmConfigPorts<'_>, addr: &OmAddress) -> Option<String> {
    let session = addr.session_id.as_deref().filter(|id| !id.is_empty())?;
    (ports.session_model)(session).filter(|model| !model.is_empty())
}

/// `factoryOmFallback`: the factory project's default when addressed, else the first mode default.
fn fallback_model(ports: &OmConfigPorts<'_>, addr: &OmAddress) -> Option<String> {
    if addr.factory().is_some() {
        ports.factory_default.clone()
    } else {
        ports.mode_default.clone()
    }
}

/// `readStoredOMConfig` for the request: the live session model, else the fallback.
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

/// `GET /web/config/om`.
pub fn get_om_config(ports: &OmConfigPorts<'_>, addr: &OmAddress) -> Outcome {
    let (store, user) = match settings_row(ports, addr) {
        Ok(row) => row,
        Err(outcome) => return outcome,
    };
    let record = match store.get(LOCAL_ORG, &user) {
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
