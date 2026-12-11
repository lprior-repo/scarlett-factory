//! Per-tenant model-credential snapshot cache: `TenantCredentialStore` and
//! `primeTenantCredentials` (`@mastra/factory` dist `routes/tenant-credentials.js:12-86`).

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::future::{BoxFuture, Either, FutureExt, Shared, select};

use crate::StartError;

/// `SNAPSHOT_TTL_MS` (`tenant-credentials.js:9`).
pub const SNAPSHOT_TTL_MS: u64 = 15_000;
/// `MAX_CACHED_TENANTS` (`tenant-credentials.js:11`).
pub const MAX_CACHED_TENANTS: usize = 1_000;

/// `tenant.credentialScope`. `factory` reads the organization's credentials,
/// `user` reads the account's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CredentialScope {
    User,
    Factory,
}

/// Storage scope a credential row was saved at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredScope {
    User,
    Org,
}

impl CredentialScope {
    /// `storedScopeFor(runScope)` (`provider-credentials.js:92`): `factory` reads `org`, everything else `user`.
    pub fn stored(self) -> StoredScope {
        match self {
            Self::Factory => StoredScope::Org,
            Self::User => StoredScope::User,
        }
    }
}

/// One `listCredentials` row (`storage/domains/credentials/base.js:172`).
#[derive(Debug, Clone, PartialEq)]
pub struct CredentialRecord {
    pub provider: String,
    pub scope: StoredScope,
    pub credential: serde_json::Value,
}

/// `storage.listCredentials(orgId, userId)`: the user's rows plus the org's rows.
pub trait CredentialLister: Send + Sync + 'static {
    fn list_credentials(
        &self,
        org_id: &str,
        user_id: &str,
    ) -> impl Future<Output = Result<Vec<CredentialRecord>, StartError>> + Send;
}

/// Wall clock in epoch milliseconds, injected so the TTL is testable.
pub trait Clock: Send + Sync + 'static {
    fn now_ms(&self) -> u64;
}

/// `Date.now()`.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64)
    }
}

type Hydration = Shared<BoxFuture<'static, Result<(), StartError>>>;

/// `TenantCredentialStore` state. `fetched_at` starts at 0, as in
/// `#fetchedAt = 0`, so a store is stale until its first hydrate.
#[derive(Default)]
struct Snapshot {
    fetched_at: u64,
    records: HashMap<String, serde_json::Value>,
    /// `#hydrating`: the one in-flight hydrate every concurrent caller joins,
    /// tagged so the hydrate can clear only its own slot.
    hydrating: Option<(u64, Hydration)>,
    next_hydration: u64,
}

type SharedSnapshot = Arc<Mutex<Snapshot>>;

fn lock(snapshot: &Mutex<Snapshot>) -> MutexGuard<'_, Snapshot> {
    snapshot.lock().unwrap_or_else(PoisonError::into_inner)
}

type StoreKey = (String, String, CredentialScope);

/// `tenantStores`: keyed by tenant and scope, with the insertion order kept so
/// the oldest-inserted store is evicted past the cap.
#[derive(Default)]
struct Stores {
    by_key: HashMap<StoreKey, (u64, SharedSnapshot)>,
    order: BTreeMap<u64, StoreKey>,
    next_seq: u64,
}

impl Stores {
    fn remove(&mut self, key: &StoreKey) {
        if let Some((seq, _)) = self.by_key.remove(key) {
            self.order.remove(&seq);
        }
    }
}

/// The tenant snapshot cache that the pending-start dispatcher primes before a
/// session run (`dispatcher.js:1108`, via `primeTenantCredentials`).
pub struct TenantCredentialCache<L, C> {
    lister: Arc<L>,
    clock: Arc<C>,
    stores: Mutex<Stores>,
}

impl<L: CredentialLister, C: Clock> TenantCredentialCache<L, C> {
    pub fn new(lister: L, clock: C) -> Self {
        Self {
            lister: Arc::new(lister),
            clock: Arc::new(clock),
            stores: Mutex::new(Stores::default()),
        }
    }

    /// `primeTenantCredentials` (`tenant-credentials.js:59`): both exclusive
    /// scopes, concurrently, as `Promise.all`. The first settled `ensureFresh`
    /// decides the prime: a rejection returns at once, and the sibling keeps
    /// running on `spawn`, since the dist leaves it running. A success waits for
    /// the sibling and returns its error if it fails.
    pub async fn prime(
        self: &Arc<Self>,
        org_id: &str,
        user_id: &str,
        spawn: impl FnOnce(BoxFuture<'static, ()>),
    ) -> Result<(), StartError> {
        let user = self.ensure_detached(org_id, user_id, CredentialScope::User);
        let factory = self.ensure_detached(org_id, user_id, CredentialScope::Factory);
        let (settled, sibling) = match select(user, factory).await {
            Either::Left(pair) | Either::Right(pair) => pair,
        };
        match settled {
            Err(error) => {
                spawn(sibling.map(|_| ()).boxed());
                Err(error)
            }
            Ok(()) => sibling.await,
        }
    }

    fn ensure_detached(
        self: &Arc<Self>,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
    ) -> BoxFuture<'static, Result<(), StartError>> {
        let cache = Arc::clone(self);
        let (org_id, user_id) = (org_id.to_owned(), user_id.to_owned());
        async move { cache.ensure_fresh(&org_id, &user_id, scope).await }.boxed()
    }

    /// `TenantCredentialStore.ensureFresh` (`tenant-credentials.js:34`).
    pub async fn ensure_fresh(
        &self,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
    ) -> Result<(), StartError> {
        let snapshot = self.store(org_id, user_id, scope);
        let hydration = {
            let mut state = lock(&snapshot);
            if self.clock.now_ms().saturating_sub(state.fetched_at) < SNAPSHOT_TTL_MS {
                return Ok(());
            }
            match &state.hydrating {
                Some((_, hydration)) => hydration.clone(),
                None => {
                    let id = state.next_hydration;
                    state.next_hydration += 1;
                    let hydration = self.hydrate(
                        Arc::downgrade(&snapshot),
                        id,
                        org_id.to_owned(),
                        user_id.to_owned(),
                        scope.stored(),
                    );
                    state.hydrating = Some((id, hydration.clone()));
                    hydration
                }
            }
        };
        hydration.await
    }

    /// `#hydrate` (`tenant-credentials.js:41`): replaces the snapshot with the
    /// rows of the scope's storage and stamps `fetchedAt`. The `finally` of
    /// `this.#hydrating` clears this hydrate's slot on every settlement.
    fn hydrate(
        &self,
        snapshot: Weak<Mutex<Snapshot>>,
        id: u64,
        org_id: String,
        user_id: String,
        stored: StoredScope,
    ) -> Hydration {
        let lister = Arc::clone(&self.lister);
        let clock = Arc::clone(&self.clock);
        async move {
            let listed = lister.list_credentials(&org_id, &user_id).await;
            // Weak, so the stored hydration never owns its own snapshot: a
            // store dropped mid-hydrate is freed once its callers are gone.
            let Some(snapshot) = snapshot.upgrade() else {
                return listed.map(|_| ());
            };
            let mut state = lock(&snapshot);
            let result = listed.map(|rows| {
                state.records = rows
                    .into_iter()
                    .filter(|row| row.scope == stored)
                    .map(|row| (row.provider, row.credential))
                    .collect();
                state.fetched_at = clock.now_ms();
            });
            if state
                .hydrating
                .as_ref()
                .is_some_and(|(current, _)| *current == id)
            {
                state.hydrating = None;
            }
            result
        }
        .boxed()
        .shared()
    }

    /// `TenantCredentialStore.get`: the cached credential, without hydrating.
    pub fn get(
        &self,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
        provider: &str,
    ) -> Option<serde_json::Value> {
        let key = (org_id.to_owned(), user_id.to_owned(), scope);
        let stores = lock_stores(&self.stores);
        let (_, snapshot) = stores.by_key.get(&key)?;
        lock(snapshot).records.get(provider).cloned()
    }

    /// `invalidateTenantCredentialSnapshots` (`tenant-credentials.js:219`): a
    /// user write drops that user's two stores; an org write drops every store
    /// under the organization. Dropped stores that are still hydrating keep
    /// their in-flight write, as the dist's orphaned store does.
    pub fn invalidate(&self, org_id: &str, user_id: Option<&str>) {
        let mut stores = lock_stores(&self.stores);
        match user_id.filter(|user| !user.is_empty()) {
            Some(user) => {
                for scope in [CredentialScope::User, CredentialScope::Factory] {
                    stores.remove(&(org_id.to_owned(), user.to_owned(), scope));
                }
            }
            None => {
                let keys: Vec<StoreKey> = stores
                    .by_key
                    .keys()
                    .filter(|(org, _, _)| org == org_id)
                    .cloned()
                    .collect();
                for key in &keys {
                    stores.remove(key);
                }
            }
        }
    }

    /// `storeFor` (`tenant-credentials.js:128`): returns the store for a tenant
    /// and scope, creating it on first use and evicting the oldest-inserted
    /// store once the cap is reached.
    fn store(&self, org_id: &str, user_id: &str, scope: CredentialScope) -> SharedSnapshot {
        let key = (org_id.to_owned(), user_id.to_owned(), scope);
        let mut stores = lock_stores(&self.stores);
        if let Some((_, snapshot)) = stores.by_key.get(&key) {
            return Arc::clone(snapshot);
        }
        if stores.by_key.len() >= MAX_CACHED_TENANTS
            && let Some((_, oldest)) = stores.order.pop_first()
        {
            stores.by_key.remove(&oldest);
        }
        let seq = stores.next_seq;
        stores.next_seq += 1;
        let snapshot = SharedSnapshot::default();
        stores.order.insert(seq, key.clone());
        stores.by_key.insert(key, (seq, Arc::clone(&snapshot)));
        snapshot
    }
}

fn lock_stores(stores: &Mutex<Stores>) -> MutexGuard<'_, Stores> {
    stores.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::task::{Context, Poll};

    use futures_util::future::join;
    use serde_json::json;

    use super::*;

    const ORG: &str = "org";
    const START_MS: u64 = 1_000_000;

    /// Yields once, so a hydrate stays in flight long enough for a second caller to join it.
    struct YieldOnce(bool);

    impl Future for YieldOnce {
        type Output = ();

        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if self.0 {
                return Poll::Ready(());
            }
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }

    struct FakeLister {
        rows: Vec<CredentialRecord>,
        calls: Arc<AtomicUsize>,
        fail_next: Arc<AtomicBool>,
    }

    impl CredentialLister for FakeLister {
        fn list_credentials(
            &self,
            _org_id: &str,
            _user_id: &str,
        ) -> impl Future<Output = Result<Vec<CredentialRecord>, StartError>> + Send {
            let rows = self.rows.clone();
            let calls = Arc::clone(&self.calls);
            let fail = self.fail_next.swap(false, Ordering::SeqCst);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                YieldOnce(false).await;
                if fail {
                    return Err(StartError::unknown("credential storage unavailable"));
                }
                Ok(rows)
            }
        }
    }

    struct TestClock(Arc<AtomicU64>);

    impl Clock for TestClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct Harness {
        cache: Arc<TenantCredentialCache<FakeLister, TestClock>>,
        calls: Arc<AtomicUsize>,
        fail_next: Arc<AtomicBool>,
        now: Arc<AtomicU64>,
    }

    fn harness(rows: Vec<CredentialRecord>) -> Harness {
        let calls = Arc::new(AtomicUsize::new(0));
        let fail_next = Arc::new(AtomicBool::new(false));
        let now = Arc::new(AtomicU64::new(START_MS));
        let lister = FakeLister {
            rows,
            calls: Arc::clone(&calls),
            fail_next: Arc::clone(&fail_next),
        };
        Harness {
            cache: Arc::new(TenantCredentialCache::new(
                lister,
                TestClock(Arc::clone(&now)),
            )),
            calls,
            fail_next,
            now,
        }
    }

    fn row(provider: &str, scope: StoredScope) -> CredentialRecord {
        CredentialRecord {
            provider: provider.to_owned(),
            scope,
            credential: json!({ "type": "api_key", "key": provider }),
        }
    }

    fn mixed_rows() -> Vec<CredentialRecord> {
        vec![
            row("anthropic", StoredScope::User),
            row("openai", StoredScope::Org),
        ]
    }

    fn calls(h: &Harness) -> usize {
        h.calls.load(Ordering::SeqCst)
    }

    /// `prime` with the detached sibling driven to completion, so tests see the
    /// state the dist reaches once both `ensureFresh` calls settle.
    fn prime_all(h: &Harness, org_id: &str, user_id: &str) -> Result<(), StartError> {
        let mut sibling = None;
        let result = futures_executor::block_on(h.cache.prime(org_id, user_id, |f| {
            sibling = Some(f);
        }));
        if let Some(sibling) = sibling {
            futures_executor::block_on(sibling);
        }
        result
    }

    #[test]
    fn prime_hydrates_each_scope_from_its_storage_rows_and_serves_within_ttl()
    -> Result<(), StartError> {
        let h = harness(mixed_rows());
        prime_all(&h, ORG, "u1")?;
        assert_eq!(calls(&h), 2);
        assert!(
            h.cache
                .get(ORG, "u1", CredentialScope::User, "anthropic")
                .is_some()
        );
        assert!(
            h.cache
                .get(ORG, "u1", CredentialScope::User, "openai")
                .is_none()
        );
        assert!(
            h.cache
                .get(ORG, "u1", CredentialScope::Factory, "openai")
                .is_some()
        );
        assert!(
            h.cache
                .get(ORG, "u1", CredentialScope::Factory, "anthropic")
                .is_none()
        );

        h.now.fetch_add(SNAPSHOT_TTL_MS - 1, Ordering::SeqCst);
        prime_all(&h, ORG, "u1")?;
        assert_eq!(
            calls(&h),
            2,
            "snapshot younger than the TTL is not rehydrated"
        );

        h.now.fetch_add(1, Ordering::SeqCst);
        prime_all(&h, ORG, "u1")?;
        assert_eq!(
            calls(&h),
            4,
            "snapshot at the TTL is rehydrated for both scopes"
        );
        Ok(())
    }

    #[test]
    fn concurrent_callers_coalesce_into_one_hydrate() -> Result<(), StartError> {
        let h = harness(mixed_rows());
        let (first, second) = futures_executor::block_on(join(
            h.cache.ensure_fresh(ORG, "u1", CredentialScope::User),
            h.cache.ensure_fresh(ORG, "u1", CredentialScope::User),
        ));
        first?;
        second?;
        assert_eq!(calls(&h), 1);
        Ok(())
    }

    #[test]
    fn concurrent_callers_share_a_failed_hydrate_then_the_next_call_retries()
    -> Result<(), StartError> {
        let h = harness(mixed_rows());
        h.fail_next.store(true, Ordering::SeqCst);
        let (first, second) = futures_executor::block_on(join(
            h.cache.ensure_fresh(ORG, "u1", CredentialScope::User),
            h.cache.ensure_fresh(ORG, "u1", CredentialScope::User),
        ));
        assert!(first.is_err());
        assert!(second.is_err());
        assert_eq!(
            calls(&h),
            1,
            "a joined caller reports the shared failure without a second read"
        );

        futures_executor::block_on(h.cache.ensure_fresh(ORG, "u1", CredentialScope::User))?;
        assert_eq!(calls(&h), 2);
        assert!(
            h.cache
                .get(ORG, "u1", CredentialScope::User, "anthropic")
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn prime_error_fails_fast_and_hands_the_sibling_to_the_spawner() {
        let h = harness(mixed_rows());
        h.fail_next.store(true, Ordering::SeqCst);
        let mut spawned = Vec::new();
        let result = futures_executor::block_on(h.cache.prime(ORG, "u1", |f| spawned.push(f)));
        assert!(result.is_err());
        assert_eq!(spawned.len(), 1);
        for sibling in spawned {
            futures_executor::block_on(sibling);
        }
        assert_eq!(calls(&h), 2);
    }

    #[test]
    fn failed_scope_does_not_stop_the_other_scope_hydrating() {
        let h = harness(mixed_rows());
        h.fail_next.store(true, Ordering::SeqCst);
        let result = prime_all(&h, ORG, "u1");
        assert!(result.is_err());
        assert_eq!(
            calls(&h),
            2,
            "both scopes hydrate though the user scope fails"
        );
        assert!(
            h.cache
                .get(ORG, "u1", CredentialScope::Factory, "openai")
                .is_some()
        );
    }

    #[test]
    fn dropped_store_with_an_in_flight_hydrate_is_freed() {
        let h = harness(mixed_rows());
        let weak = Arc::downgrade(&h.cache.store(ORG, "u1", CredentialScope::User));
        let pending = h
            .cache
            .ensure_fresh(ORG, "u1", CredentialScope::User)
            .now_or_never();
        assert!(pending.is_none(), "the hydrate is still in flight");
        h.cache.invalidate(ORG, Some("u1"));
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn store_cap_evicts_the_oldest_inserted_store() -> Result<(), StartError> {
        let h = harness(vec![row("anthropic", StoredScope::User)]);
        for i in 0..MAX_CACHED_TENANTS {
            futures_executor::block_on(h.cache.ensure_fresh(
                ORG,
                &format!("u{i}"),
                CredentialScope::User,
            ))?;
        }
        assert!(
            h.cache
                .get(ORG, "u0", CredentialScope::User, "anthropic")
                .is_some()
        );

        let overflow = format!("u{MAX_CACHED_TENANTS}");
        futures_executor::block_on(h.cache.ensure_fresh(ORG, &overflow, CredentialScope::User))?;
        assert!(
            h.cache
                .get(ORG, "u0", CredentialScope::User, "anthropic")
                .is_none()
        );
        assert!(
            h.cache
                .get(ORG, "u1", CredentialScope::User, "anthropic")
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn user_invalidation_drops_only_that_users_stores() -> Result<(), StartError> {
        let h = harness(mixed_rows());
        prime_all(&h, ORG, "u1")?;
        prime_all(&h, ORG, "u2")?;
        assert_eq!(calls(&h), 4);

        h.cache.invalidate(ORG, Some("u1"));
        prime_all(&h, ORG, "u1")?;
        assert_eq!(calls(&h), 6);
        prime_all(&h, ORG, "u2")?;
        assert_eq!(calls(&h), 6, "the other user's snapshot is still fresh");
        Ok(())
    }

    #[test]
    fn org_invalidation_drops_every_store_under_the_org() -> Result<(), StartError> {
        let h = harness(mixed_rows());
        prime_all(&h, ORG, "u1")?;
        prime_all(&h, ORG, "u2")?;
        prime_all(&h, "other", "u1")?;
        assert_eq!(calls(&h), 6);

        h.cache.invalidate(ORG, None);
        prime_all(&h, ORG, "u1")?;
        assert_eq!(calls(&h), 8);
        prime_all(&h, "other", "u1")?;
        assert_eq!(calls(&h), 8, "another organization's snapshot is untouched");
        Ok(())
    }
}
