use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};

use serde_json::Value;

use super::js::{not_a_function, object, template, to_js_string, truthy};
use super::ports::{Failure, StartConfig, StartPorts, call_array, warn};

const SNAPSHOT_TTL_MS: i64 = 15_000;
const MAX_CACHED_TENANTS: usize = 1_000;
const INIT_RETRY_MS: i64 = 15_000;
const PROVIDER_DEFAULT_MODELS: [(&str, &str); 5] = [
    ("anthropic", "anthropic/claude-fable-5"),
    ("openai-codex", "openai/gpt-5.6-sol"),
    ("github-copilot", "github-copilot/gpt-4.1"),
    ("kimi-for-coding", "kimi-code-plan-cn/kimi-for-coding"),
    ("xai", "xai/grok-4.5"),
];
const STORAGE_UNAVAILABLE: &str =
    "[factory] model credential storage is unavailable; providers will show as not set:";

fn auth_provider_id(provider: &str) -> &str {
    match provider {
        "openai" => "openai-codex",
        "kimi-code-plan-cn" => "kimi-for-coding",
        other => other,
    }
}

fn stored_scope(run_scope: &Option<Value>) -> &'static str {
    if run_scope.as_ref().and_then(Value::as_str) == Some("factory") {
        "org"
    } else {
        "user"
    }
}

#[derive(Default)]
struct Snapshot {
    connected: HashMap<String, bool>,
    fetched_at: i64,
}

#[derive(Default)]
pub struct TenantStores {
    snapshots: RefCell<HashMap<String, Snapshot>>,
    inserted: RefCell<VecDeque<String>>,
    failed_init_at: Cell<Option<i64>>,
    last_reported: Cell<Option<u32>>,
}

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
                if self.mark_and_was_reported(&error) {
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

    fn mark_and_was_reported(&self, error: &Failure) -> bool {
        // Records this failure identity and returns whether it was already
        // recorded by a previous call. Mutates `last_reported` as a side
        // effect. Cell ordering invariant in `TenantStores`: no borrow guard
        // is ever held while calling another Cell accessor; each borrow is a
        // temporary. Preserve that invariant to avoid borrow panics.
        let last = &self.stores.last_reported;
        let same = error.identity.is_some() && last.get() == error.identity;
        if !same {
            last.set(error.identity);
        }
        same
    }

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

    fn ensure_fresh(&self, ports: &dyn StartPorts) -> Result<(), Failure> {
        if self.now_ms - self.fetched_at() < SNAPSHOT_TTL_MS {
            return Ok(());
        }
        self.hydrate(ports)
    }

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
        Ok(PROVIDER_DEFAULT_MODELS
            .iter()
            .find(|(provider, _)| self.has(provider))
            .map(|(_, model)| (*model).to_string()))
    }
}
