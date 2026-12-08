//! Process-wide tenant credential snapshots, the Rust side of
//! `primeTenantCredentialsForTenant` in `@mastra/factory`'s
//! `routes/tenant-credentials.js`. A snapshot is fresh for `SNAPSHOT_TTL`, and
//! at most `MAX_CACHED_TENANTS` tenants are kept; the oldest-inserted tenant is
//! evicted first, as the shipped `Map` does.

use std::collections::BTreeMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use serde_json::Value;
use sqlx::PgPool;

use super::SandboxEnvKey;
use super::factory_model_credential_reads::read_credential_snapshot;
use super::factory_model_projection::CredentialScope;

/// `SNAPSHOT_TTL_MS` in the shipped module.
const SNAPSHOT_TTL: Duration = Duration::from_millis(15_000);
/// `MAX_CACHED_TENANTS` in the shipped module.
const MAX_CACHED_TENANTS: usize = 1_000;

#[derive(Default)]
struct Entry {
    fetched_at: Option<Instant>,
    secrets: BTreeMap<String, Value>,
}

/// Keyed `org\0user\0scope`; iteration order is insertion order.
#[derive(Default)]
struct Stores(IndexMap<String, Entry>);

static STORES: LazyLock<Mutex<Stores>> = LazyLock::new(Mutex::default);

fn lock_stores() -> MutexGuard<'static, Stores> {
    STORES.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Stores {
    /// Inserts an empty store for `key` if absent, evicting the oldest-inserted
    /// store when the cache overflows.
    fn ensure(&mut self, key: &str) {
        if self.0.contains_key(key) {
            return;
        }
        self.0.insert(key.to_owned(), Entry::default());
        if self.0.len() > MAX_CACHED_TENANTS {
            self.0.shift_remove_index(0);
        }
    }

    fn is_fresh(&self, key: &str) -> bool {
        self.0
            .get(key)
            .and_then(|entry| entry.fetched_at)
            .is_some_and(|at| at.elapsed() < SNAPSHOT_TTL)
    }
}

/// `factory` runs read the org rows; every other run scope reads the user rows.
fn credential_scope(run_scope: &str) -> CredentialScope {
    if run_scope == "factory" {
        CredentialScope::Org
    } else {
        CredentialScope::User
    }
}

/// Refreshes the tenant's snapshot unless it is still fresh. A failed read is
/// logged and leaves any earlier snapshot in place; it never fails the run.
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
        stores.ensure(&store_key);
        if stores.is_fresh(&store_key) {
            return;
        }
    }
    match read_credential_snapshot(pool, org, user, key, credential_scope(run_scope)).await {
        Ok(secrets) => {
            let mut stores = lock_stores();
            if let Some(entry) = stores.0.get_mut(&store_key) {
                entry.secrets = secrets;
                entry.fetched_at = Some(Instant::now());
            }
        }
        Err(error) => {
            eprintln!("[factory] Failed to prime scoped tenant model credentials: {error}");
        }
    }
}
