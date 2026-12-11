use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use serde_json::Value;
use sqlx::PgPool;

use super::SandboxEnvKey;
use super::factory_model_credential_reads::read_credential_snapshot;
use super::factory_model_projection::CredentialScope;

const SNAPSHOT_TTL: Duration = Duration::from_millis(15_000);
const MAX_CACHED_TENANTS: usize = 1_000;

#[derive(Default)]
struct Entry {
    fetched_at: Option<Instant>,
    secrets: BTreeMap<String, Value>,
}

#[derive(Default)]
struct Stores(IndexMap<String, Entry>);

static STORES: LazyLock<Mutex<Stores>> = LazyLock::new(Mutex::default);

fn lock_stores() -> MutexGuard<'static, Stores> {
    STORES.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Stores {
    fn ensure(&mut self, key: &str) -> &mut Entry {
        if self.0.len() >= MAX_CACHED_TENANTS && !self.0.contains_key(key) {
            self.0.shift_remove_index(0);
        }
        self.0.entry(key.to_owned()).or_default()
    }
}

fn is_fresh(entry: &Entry) -> bool {
    entry
        .fetched_at
        .is_some_and(|at| at.elapsed() < SNAPSHOT_TTL)
}

fn credential_scope(run_scope: &str) -> CredentialScope {
    if run_scope == "factory" {
        CredentialScope::Org
    } else {
        CredentialScope::User
    }
}

pub(super) async fn prime_tenant_credentials_for_tenant(
    pool: &PgPool,
    key: &SandboxEnvKey,
    org: &str,
    user: &str,
    run_scope: &str,
) {
    let store_key = format!("{org}\0{user}\0{run_scope}");
    {
        let mut stores = lock_stores();
        if is_fresh(stores.ensure(&store_key)) {
            return;
        }
    }
    match read_credential_snapshot(pool, org, user, key, credential_scope(run_scope)).await {
        Ok(secrets) => {
            let mut stores = lock_stores();
            let entry = stores.ensure(&store_key);
            entry.secrets = secrets;
            entry.fetched_at = Some(Instant::now());
        }
        Err(error) => {
            eprintln!("[factory] Failed to prime scoped tenant model credentials: {error}");
        }
    }
}

pub(super) fn snapshot_providers(org: &str, user: &str, run_scope: &str) -> Option<Vec<String>> {
    let store_key = format!("{org}\0{user}\0{run_scope}");
    let stores = lock_stores();
    let entry = stores.0.get(&store_key)?;
    entry
        .fetched_at
        .map(|_| entry.secrets.keys().cloned().collect())
}
