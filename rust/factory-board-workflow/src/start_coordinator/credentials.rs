//! The tenant credential store a run reads provider keys through
//! (`routes/tenant-credentials.js`, `routes/provider-credentials.js`): a
//! snapshot of the stored credentials, refreshed at most every
//! [`SNAPSHOT_TTL_MS`], and the provider default model read off it.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};

use serde_json::Value;

use super::js::{not_a_function, object, template, to_js_string, truthy};
use super::ports::{Failure, StartConfig, StartPorts, call_array, warn};

/// How long a hydrated snapshot is considered fresh.
const SNAPSHOT_TTL_MS: i64 = 15_000;
/// Cap on cached tenant stores; the oldest-inserted is evicted beyond this.
const MAX_CACHED_TENANTS: usize = 1_000;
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

/// What the module-level state of the original holds for one tenant: the
/// providers the stored records connect (`credential !== undefined`) and when
/// the snapshot was taken.
#[derive(Default)]
struct Snapshot {
    connected: HashMap<String, bool>,
    fetched_at: i64,
}

/// The credential state that outlives one `prepare` call, as the module-level
/// `tenantStores` map and `failedInit` weak map of the original do: tenant
/// snapshots keyed by `(org, user, scope)` and the time storage init last failed.
#[derive(Default)]
pub struct TenantStores {
    snapshots: RefCell<HashMap<String, Snapshot>>,
    /// Keys of `snapshots`, oldest-inserted first (a `Map`'s iteration order).
    inserted: RefCell<VecDeque<String>>,
    failed_init_at: Cell<Option<i64>>,
    /// The init error last written to the log, by identity.
    last_reported: RefCell<Option<String>>,
}

/// One tenant's view of the shared credential state during a call.
pub struct TenantStore<'a> {
    stores: &'a TenantStores,
    registered: bool,
    deployment_providers: &'a [String],
    now_ms: i64,
    org_id: Value,
    user_id: Option<Value>,
    scope: Option<Value>,
    key: String,
}

impl<'a> TenantStore<'a> {
    pub fn new(
        stores: &'a TenantStores,
        config: &'a StartConfig,
        now_ms: i64,
        tenant: (Option<&Value>, Option<&Value>),
        scope: Option<Value>,
    ) -> Self {
        let (org, user) = tenant;
        // tenantOrgId: the org, else the per-user rung `user:<id>`.
        let org_id = match org {
            Some(org) if !org.is_null() => org.clone(),
            _ => Value::String(format!("user:{}", template(user))),
        };
        let key = format!(
            "{}\0{}\0{}",
            to_js_string(&org_id),
            template(user),
            template(scope.as_ref())
        );
        Self {
            stores,
            registered: config.credentials_registered,
            deployment_providers: &config.deployment_providers,
            now_ms,
            org_id,
            user_id: user.cloned(),
            scope,
            key,
        }
    }

    /// `getTenantCredentialsStorage`: whether the credential storage is ready.
    fn storage_ready(&self, ports: &dyn StartPorts) -> Result<bool, Failure> {
        if let Some(at) = self.stores.failed_init_at.get()
            && self.now_ms - at < INIT_RETRY_MS
        {
            return Ok(false);
        }
        match call_array(ports, "credentials.ensureReady", Vec::new()) {
            Ok(_) => {
                self.stores.failed_init_at.set(None);
                Ok(true)
            }
            Err(error) => {
                self.stores.failed_init_at.set(Some(self.now_ms));
                if self.already_reported(&error) {
                    return Ok(false);
                }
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

    /// `error === lastReportedInitError`; remembers `error` as the last reported.
    fn already_reported(&self, error: &Failure) -> bool {
        let mut last = self.stores.last_reported.borrow_mut();
        let same = error.identity.is_some() && *last == error.identity;
        if !same {
            last.clone_from(&error.identity);
        }
        same
    }

    /// `storeFor`: the tenant's store, created (evicting the oldest-inserted
    /// one at the cap) on first use.
    fn open(&self) {
        let mut snapshots = self.stores.snapshots.borrow_mut();
        if snapshots.contains_key(&self.key) {
            return;
        }
        let mut inserted = self.stores.inserted.borrow_mut();
        if snapshots.len() >= MAX_CACHED_TENANTS
            && let Some(oldest) = inserted.pop_front()
        {
            snapshots.remove(&oldest);
        }
        snapshots.insert(self.key.clone(), Snapshot::default());
        inserted.push_back(self.key.clone());
    }

    fn hydrate(&self, ports: &dyn StartPorts) -> Result<(), Failure> {
        if !self.storage_ready(ports)? {
            return Ok(());
        }
        let records = call_array(
            ports,
            "credentials.listCredentials",
            vec![
                self.org_id.clone(),
                self.user_id.clone().unwrap_or(Value::Null),
            ],
        )?;
        let records = records.as_array().ok_or_else(|| {
            Failure::type_error(not_a_function(
                &records,
                "records",
                "filter",
                " or its return value is not iterable",
            ))
        })?;
        let wanted = stored_scope(&self.scope);
        let mut connected = HashMap::new();
        for record in records {
            if record.is_null() {
                return Err(Failure::type_error(
                    "Cannot read properties of null (reading 'scope')",
                ));
            }
            if record.get("scope").and_then(Value::as_str) == Some(wanted)
                && let Some(provider) = record.get("provider").and_then(Value::as_str)
            {
                connected.insert(provider.to_string(), record.get("credential").is_some());
            }
        }
        self.stores.snapshots.borrow_mut().insert(
            self.key.clone(),
            Snapshot {
                connected,
                fetched_at: self.now_ms,
            },
        );
        Ok(())
    }

    fn fetched_at(&self) -> i64 {
        self.stores
            .snapshots
            .borrow()
            .get(&self.key)
            .map_or(0, |s| s.fetched_at)
    }

    fn has(&self, provider: &str) -> bool {
        self.stores
            .snapshots
            .borrow()
            .get(&self.key)
            .and_then(|s| s.connected.get(provider).copied())
            .unwrap_or(false)
    }

    /// Hydrate the snapshot when stale.
    fn ensure_fresh(&self, ports: &dyn StartPorts) -> Result<(), Failure> {
        if self.now_ms - self.fetched_at() < SNAPSHOT_TTL_MS {
            return Ok(());
        }
        self.hydrate(ports)
    }

    /// `primeTenantCredentialsForTenant`: best effort, no-op before registration.
    pub fn prime(&self, ports: &dyn StartPorts) -> Result<(), Failure> {
        if !self.registered {
            return Ok(());
        }
        self.open();
        match self.ensure_fresh(ports) {
            Ok(()) => Ok(()),
            Err(error) => warn(
                ports,
                "[factory] Failed to prime scoped tenant model credentials",
                object(vec![
                    ("orgId", Some(self.org_id.clone())),
                    ("userId", self.user_id.clone()),
                    ("credentialScope", self.scope.clone()),
                    ("error", Some(error.to_logged())),
                ]),
            ),
        }
    }

    fn usable(&self, model_id: &str) -> bool {
        let provider = model_id.split('/').next().unwrap_or("");
        self.has(auth_provider_id(provider))
            || self.deployment_providers.iter().any(|p| p == provider)
    }

    /// `resolveTenantProviderDefaultModel`: the model a session falls back to
    /// when its scope has no chosen default, `None` when `current` is usable.
    pub fn provider_default_model(
        &self,
        ports: &dyn StartPorts,
        current: &Value,
    ) -> Result<Option<String>, Failure> {
        if !self.registered {
            return Ok(None);
        }
        self.open();
        self.ensure_fresh(ports)?;
        if truthy(current) {
            let model = current.as_str().ok_or_else(|| {
                Failure::type_error(not_a_function(current, "modelId", "split", ""))
            })?;
            if self.usable(model) {
                return Ok(None);
            }
        }
        let default = PROVIDER_DEFAULT_MODELS
            .iter()
            .find(|(provider, _)| self.has(provider))
            .map(|(_, model)| (*model).to_string());
        Ok(default.or_else(|| {
            self.has(MASTRA_GATEWAY_PROVIDER)
                .then(|| MASTRA_GATEWAY_DEFAULT_MODEL.to_string())
        }))
    }
}
