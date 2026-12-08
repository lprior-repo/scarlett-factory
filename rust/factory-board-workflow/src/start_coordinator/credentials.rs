//! The tenant credential store a run reads provider keys through
//! (`routes/tenant-credentials.js`, `routes/provider-credentials.js`): a
//! snapshot of the stored credentials, refreshed at most every
//! [`SNAPSHOT_TTL_MS`], and the provider default model read off it.

use serde_json::{Map, Value};

use super::js::{get, object, str_of};
use super::ports::{Failure, StartConfig, StartPorts, call_array, warn};

/// How long a hydrated snapshot is considered fresh.
const SNAPSHOT_TTL_MS: i64 = 15_000;
/// A failed storage init is not retried before this long has passed.
const INIT_RETRY_MS: i64 = 15_000;
/// The providers' default models, in the order the first connected one wins.
const PROVIDER_DEFAULT_MODELS: [(&str, &str); 5] = [
    ("anthropic", "anthropic/claude-fable-5"),
    ("openai-codex", "openai/gpt-5.6-sol"),
    ("github-copilot", "github-copilot/gpt-4.1"),
    ("kimi-for-coding", "kimi-code-plan-cn/kimi-for-coding"),
    ("xai", "xai/grok-4.5"),
];
const MASTRA_GATEWAY_PROVIDER: &str = "mastra-gateway";
const MASTRA_GATEWAY_DEFAULT_MODEL: &str = "mastra/anthropic/claude-opus-5.5";
const STORAGE_UNAVAILABLE: &str =
    "[factory] model credential storage is unavailable; providers will show as not set:";

/// The catalog provider id a model's credential is stored under.
fn auth_provider_id(provider: &str) -> &str {
    match provider {
        "mastra" => MASTRA_GATEWAY_PROVIDER,
        "openai" => "openai-codex",
        "kimi-code-plan-cn" => "kimi-for-coding",
        other => other,
    }
}

/// `storedScopeFor`: the factory's runs read the organization's credentials.
fn stored_scope(run_scope: &Option<Value>) -> &'static str {
    if run_scope.as_ref().and_then(Value::as_str) == Some("factory") {
        "org"
    } else {
        "user"
    }
}

/// One tenant's credential snapshot, as the coordinator's run sees it.
pub struct TenantStore {
    registered: bool,
    deployment_providers: Vec<String>,
    now_ms: i64,
    org_id: Value,
    user_id: Value,
    scope: Option<Value>,
    snapshot: Map<String, Value>,
    fetched_at: i64,
    failed_init_at: Option<i64>,
}

impl TenantStore {
    pub fn new(
        config: &StartConfig,
        org_id: &Value,
        user_id: &Value,
        scope: Option<Value>,
    ) -> Self {
        Self {
            registered: config.credentials_registered,
            deployment_providers: config.deployment_providers.clone(),
            now_ms: config.now_ms,
            org_id: org_id.clone(),
            user_id: user_id.clone(),
            scope,
            snapshot: Map::new(),
            fetched_at: 0,
            failed_init_at: None,
        }
    }

    /// `getTenantCredentialsStorage`: whether the credential storage is ready.
    fn storage_ready(&mut self, ports: &dyn StartPorts) -> Result<bool, Failure> {
        if let Some(at) = self.failed_init_at
            && self.now_ms - at < INIT_RETRY_MS
        {
            return Ok(false);
        }
        match call_array(ports, "credentials.ensureReady", Vec::new()) {
            Ok(_) => {
                self.failed_init_at = None;
                Ok(true)
            }
            Err(error) => {
                self.failed_init_at = Some(self.now_ms);
                call_array(
                    ports,
                    "console.error",
                    vec![
                        Value::String(STORAGE_UNAVAILABLE.to_string()),
                        error.to_logged(),
                    ],
                )?;
                Ok(false)
            }
        }
    }

    fn hydrate(&mut self, ports: &dyn StartPorts) -> Result<(), Failure> {
        if !self.storage_ready(ports)? {
            return Ok(());
        }
        let records = call_array(
            ports,
            "credentials.listCredentials",
            vec![self.org_id.clone(), self.user_id.clone()],
        )?;
        let records = records
            .as_array()
            .ok_or_else(|| Failure::type_error("records.filter is not a function"))?;
        let wanted = stored_scope(&self.scope);
        let mut next = Map::new();
        for record in records.iter().filter(|r| str_of(get(r, "scope")) == wanted) {
            next.insert(
                str_of(get(record, "provider")).to_string(),
                get(record, "credential").clone(),
            );
        }
        self.snapshot = next;
        self.fetched_at = self.now_ms;
        Ok(())
    }

    /// Hydrate the snapshot when stale.
    fn ensure_fresh(&mut self, ports: &dyn StartPorts) -> Result<(), Failure> {
        if self.now_ms - self.fetched_at < SNAPSHOT_TTL_MS {
            return Ok(());
        }
        self.hydrate(ports)
    }

    /// `primeTenantCredentialsForTenant`: best effort, no-op before registration.
    pub fn prime(&mut self, ports: &dyn StartPorts) -> Result<(), Failure> {
        if !self.registered {
            return Ok(());
        }
        match self.ensure_fresh(ports) {
            Ok(()) => Ok(()),
            Err(error) => warn(
                ports,
                "[factory] Failed to prime scoped tenant model credentials",
                object(vec![
                    ("orgId", Some(self.org_id.clone())),
                    ("userId", Some(self.user_id.clone())),
                    ("credentialScope", self.scope.clone()),
                    ("error", Some(error.to_logged())),
                ]),
            ),
        }
    }

    fn usable(&self, model_id: &str) -> bool {
        let provider = model_id.split('/').next().unwrap_or("");
        self.snapshot.contains_key(auth_provider_id(provider))
            || self.deployment_providers.iter().any(|p| p == provider)
    }

    /// `resolveTenantProviderDefaultModel`: the model a session falls back to
    /// when its scope has no chosen default, `None` when `current` is usable.
    pub fn provider_default_model(
        &mut self,
        ports: &dyn StartPorts,
        current: &Value,
    ) -> Result<Option<String>, Failure> {
        if !self.registered {
            return Ok(None);
        }
        self.ensure_fresh(ports)?;
        if let Some(model) = current.as_str().filter(|m| !m.is_empty())
            && self.usable(model)
        {
            return Ok(None);
        }
        let default = PROVIDER_DEFAULT_MODELS
            .iter()
            .find(|(provider, _)| self.snapshot.contains_key(*provider))
            .map(|(_, model)| (*model).to_string());
        Ok(default.or_else(|| {
            self.snapshot
                .contains_key(MASTRA_GATEWAY_PROVIDER)
                .then(|| MASTRA_GATEWAY_DEFAULT_MODEL.to_string())
        }))
    }
}
