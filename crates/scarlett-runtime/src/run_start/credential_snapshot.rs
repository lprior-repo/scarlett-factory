use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use futures_util::future::{BoxFuture, Either, FutureExt, Shared, select};

use crate::run_start::StartError;

pub const SNAPSHOT_TTL_MS: u64 = 15_000;
pub const MAX_CACHED_TENANTS: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CredentialScope {
    User,
    Factory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredScope {
    User,
    Org,
}

impl CredentialScope {
    pub fn stored(self) -> StoredScope {
        match self {
            Self::Factory => StoredScope::Org,
            Self::User => StoredScope::User,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CredentialRecord {
    pub provider: String,
    pub scope: StoredScope,
    pub credential: serde_json::Value,
}

pub trait CredentialLister: Send + Sync + 'static {
    fn list_credentials(
        &self,
        org_id: &str,
        user_id: &str,
    ) -> impl Future<Output = Result<Vec<CredentialRecord>, StartError>> + Send;
}

pub trait Clock: Send + Sync + 'static {
    fn now_ms(&self) -> u64;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(elapsed) => match u64::try_from(elapsed.as_millis()) {
                Ok(milliseconds) => milliseconds,
                Err(_) => u64::MAX,
            },
            Err(_) => 0,
        }
    }
}

type Hydration = Shared<BoxFuture<'static, Result<(), StartError>>>;

/// How many times `ensure_fresh` reauthorizes when its snapshot is invalidated
/// while a hydration is in flight before giving up.
const MAX_HYDRATION_ATTEMPTS: usize = 8;

#[derive(Default)]
struct Snapshot {
    hydrated: bool,
    fetched_at: u64,
    records: HashMap<String, serde_json::Value>,
    hydrating: Option<(u64, Hydration)>,
    next_hydration: u64,
}

struct CachedSnapshot {
    invalidated: AtomicBool,
    state: Mutex<Snapshot>,
}

type SharedSnapshot = Arc<CachedSnapshot>;

fn lock(snapshot: &CachedSnapshot) -> MutexGuard<'_, Snapshot> {
    match snapshot.state.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    }
}

type StoreKey = (String, String, CredentialScope);

#[derive(Default)]
struct Stores {
    by_key: HashMap<StoreKey, (u64, SharedSnapshot)>,
    order: BTreeMap<u64, StoreKey>,
    next_seq: u64,
}

impl Stores {
    fn remove(&mut self, key: &StoreKey) {
        if let Some((seq, snapshot)) = self.by_key.remove(key) {
            snapshot.invalidated.store(true, Ordering::Release);
            self.order.remove(&seq);
        }
    }
}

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

    pub async fn ensure_fresh(
        &self,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
    ) -> Result<(), StartError> {
        for _ in 0..MAX_HYDRATION_ATTEMPTS {
            let snapshot = self.store(org_id, user_id, scope);
            let fresh = {
                let state = lock(&snapshot);
                !snapshot.invalidated.load(Ordering::Acquire)
                    && state.hydrated
                    && self.clock.now_ms().saturating_sub(state.fetched_at) < SNAPSHOT_TTL_MS
            };
            if fresh {
                return Ok(());
            }
            let hydration = {
                let mut state = lock(&snapshot);
                if snapshot.invalidated.load(Ordering::Acquire) {
                    continue;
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
            hydration.await?;
            // An invalidation during the hydration orphans this snapshot: its
            // records predate the credential change that triggered it. Reject
            // the stale result and reauthorize against the current store.
            let current = self.store(org_id, user_id, scope);
            if Arc::ptr_eq(&current, &snapshot) && !snapshot.invalidated.load(Ordering::Acquire) {
                return Ok(());
            }
        }
        Err(StartError::unknown(
            "tenant credential snapshot was invalidated repeatedly during hydration",
        ))
    }

    fn hydrate(
        &self,
        snapshot: Weak<CachedSnapshot>,
        id: u64,
        org_id: String,
        user_id: String,
        stored: StoredScope,
    ) -> Hydration {
        let lister = Arc::clone(&self.lister);
        let clock = Arc::clone(&self.clock);
        async move {
            let listed = lister.list_credentials(&org_id, &user_id).await;
            let Some(snapshot) = snapshot.upgrade() else {
                return listed.map(|_| ());
            };
            let mut state = lock(&snapshot);
            let result = listed.map(|rows| {
                if !snapshot.invalidated.load(Ordering::Acquire) {
                    state.records = rows
                        .into_iter()
                        .filter(|row| row.scope == stored)
                        .map(|row| (row.provider, row.credential))
                        .collect();
                    state.fetched_at = clock.now_ms();
                    state.hydrated = true;
                }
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

    pub fn get(
        &self,
        org_id: &str,
        user_id: &str,
        scope: CredentialScope,
        provider: &str,
    ) -> Option<serde_json::Value> {
        let key = (org_id.to_owned(), user_id.to_owned(), scope);
        let snapshot = {
            let stores = lock_stores(&self.stores);
            Arc::clone(&stores.by_key.get(&key)?.1)
        };
        if snapshot.invalidated.load(Ordering::Acquire) {
            return None;
        }
        let credential = lock(&snapshot).records.get(provider).cloned();
        (!snapshot.invalidated.load(Ordering::Acquire))
            .then_some(credential)
            .flatten()
    }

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

    fn store(&self, org_id: &str, user_id: &str, scope: CredentialScope) -> SharedSnapshot {
        let key = (org_id.to_owned(), user_id.to_owned(), scope);
        let mut stores = lock_stores(&self.stores);
        if let Some((_, snapshot)) = stores.by_key.get(&key) {
            return Arc::clone(snapshot);
        }
        if stores.by_key.len() >= MAX_CACHED_TENANTS
            && let Some((_, oldest)) = stores.order.pop_first()
            && let Some((_, snapshot)) = stores.by_key.remove(&oldest)
        {
            snapshot.invalidated.store(true, Ordering::Release);
        }
        let seq = stores.next_seq;
        stores.next_seq += 1;
        let snapshot = Arc::new(CachedSnapshot {
            invalidated: AtomicBool::new(false),
            state: Mutex::new(Snapshot::default()),
        });
        stores.order.insert(seq, key.clone());
        stores.by_key.insert(key, (seq, Arc::clone(&snapshot)));
        snapshot
    }
}

fn lock_stores(stores: &Mutex<Stores>) -> MutexGuard<'_, Stores> {
    match stores.lock() {
        Ok(stores) => stores,
        Err(poisoned) => poisoned.into_inner(),
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};

    use futures_util::future::join;
    use serde_json::json;

    use super::*;

    const ORG: &str = "org";
    const START_MS: u64 = 1_000_000;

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
    fn zero_clock_still_hydrates_and_serves_credentials() -> Result<(), StartError> {
        let calls = Arc::new(AtomicUsize::new(0));
        let fail_next = Arc::new(AtomicBool::new(false));
        let lister = FakeLister {
            rows: mixed_rows(),
            calls: Arc::clone(&calls),
            fail_next: Arc::clone(&fail_next),
        };
        let cache = Arc::new(TenantCredentialCache::new(
            lister,
            TestClock(Arc::new(AtomicU64::new(0))),
        ));
        let mut sibling = None;
        futures_executor::block_on(cache.prime(ORG, "u1", |f| sibling = Some(f)))?;
        if let Some(sibling) = sibling {
            futures_executor::block_on(sibling);
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "a never-hydrated snapshot is fetched even when the clock reads within the TTL of zero"
        );
        assert!(
            cache
                .get(ORG, "u1", CredentialScope::User, "anthropic")
                .is_some()
        );
        assert!(
            cache
                .get(ORG, "u1", CredentialScope::Factory, "openai")
                .is_some()
        );
        Ok(())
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
    fn get_does_not_hold_store_lock_while_waiting_for_snapshot_lock() {
        let h = harness(mixed_rows());
        let snapshot = h.cache.store(ORG, "u1", CredentialScope::User);
        let state = lock(&snapshot);
        let cache = Arc::clone(&h.cache);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            started_tx.send(()).expect("test receiver is alive");
            cache.get(ORG, "u1", CredentialScope::User, "anthropic")
        });
        started_rx.recv().expect("lookup thread started");
        let cache = Arc::clone(&h.cache);
        let (invalidated_tx, invalidated_rx) = std::sync::mpsc::channel();
        let invalidator = std::thread::spawn(move || {
            cache.invalidate(ORG, Some("u1"));
            invalidated_tx.send(()).expect("test receiver is alive");
        });
        let invalidation_completed = invalidated_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .is_ok();
        drop(state);
        invalidator.join().expect("invalidation thread completes");
        assert!(
            reader
                .join()
                .expect("lookup completes after snapshot unlock")
                .is_none()
        );
        assert!(
            invalidation_completed,
            "store invalidation must not wait for the snapshot lock"
        );
    }

    #[test]
    fn org_invalidation_marks_every_removed_snapshot_stale() -> Result<(), StartError> {
        let h = harness(mixed_rows());
        prime_all(&h, ORG, "u1")?;
        let user_snapshot = h.cache.store(ORG, "u1", CredentialScope::User);
        let factory_snapshot = h.cache.store(ORG, "u1", CredentialScope::Factory);

        h.cache.invalidate(ORG, None);

        assert!(user_snapshot.invalidated.load(Ordering::Acquire));
        assert!(factory_snapshot.invalidated.load(Ordering::Acquire));
        assert!(
            h.cache
                .get(ORG, "u1", CredentialScope::User, "anthropic")
                .is_none()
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

    /// A lister whose futures hold mid-hydration until the test releases them,
    /// and which runs one queued action per fetch before resolving. Each fetch
    /// serves a versioned credential so a test can tell which hydration a
    /// snapshot came from.
    struct GatedLister {
        calls: Arc<AtomicUsize>,
        on_fetch: Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>,
    }

    impl CredentialLister for GatedLister {
        fn list_credentials(
            &self,
            _org_id: &str,
            _user_id: &str,
        ) -> impl Future<Output = Result<Vec<CredentialRecord>, StartError>> + Send {
            let calls = Arc::clone(&self.calls);
            let on_fetch = Arc::clone(&self.on_fetch);
            async move {
                let version = calls.fetch_add(1, Ordering::SeqCst) + 1;
                YieldOnce(false).await;
                if let Some(action) = on_fetch
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pop()
                {
                    action();
                }
                Ok(vec![CredentialRecord {
                    provider: "anthropic".to_owned(),
                    scope: StoredScope::User,
                    credential: json!({ "type": "api_key", "key": format!("v{version}") }),
                }])
            }
        }
    }

    fn gated_harness() -> (
        Arc<TenantCredentialCache<GatedLister, TestClock>>,
        Arc<AtomicUsize>,
        Arc<Mutex<Vec<Box<dyn FnOnce() + Send>>>>,
    ) {
        let calls = Arc::new(AtomicUsize::new(0));
        let on_fetch = Arc::new(Mutex::new(Vec::new()));
        let cache = Arc::new(TenantCredentialCache::new(
            GatedLister {
                calls: Arc::clone(&calls),
                on_fetch: Arc::clone(&on_fetch),
            },
            TestClock(Arc::new(AtomicU64::new(START_MS))),
        ));
        (cache, calls, on_fetch)
    }

    #[test]
    fn concurrent_invalidation_and_get_never_serves_the_removed_snapshot() {
        let (cache, _, _) = gated_harness();
        let cache_for_reader = Arc::clone(&cache);
        let reader = std::thread::spawn(move || {
            cache_for_reader.get(ORG, "u1", CredentialScope::User, "anthropic")
        });
        cache.invalidate(ORG, Some("u1"));
        assert!(reader.join().expect("lookup thread completes").is_none());
    }

    #[test]
    fn invalidation_during_a_held_hydration_discards_the_stale_snapshot_and_reauthorizes()
    -> Result<(), StartError> {
        let (cache, calls, on_fetch) = gated_harness();
        on_fetch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Box::new({
                let cache = Arc::clone(&cache);
                move || cache.invalidate(ORG, Some("u1"))
            }));

        futures_executor::block_on(cache.ensure_fresh(ORG, "u1", CredentialScope::User))?;

        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "the stale hydration is rejected and reauthorized against the current store"
        );
        assert_eq!(
            cache
                .get(ORG, "u1", CredentialScope::User, "anthropic")
                .and_then(|credential| credential.get("key").cloned())
                .and_then(|key| key.as_str().map(str::to_owned)),
            Some("v2".to_owned()),
            "the served credential comes from the post-invalidation hydration"
        );
        Ok(())
    }

    #[test]
    fn repeated_invalidation_during_hydration_fails_instead_of_serving_stale() {
        let (cache, calls, on_fetch) = gated_harness();
        for _ in 0..MAX_HYDRATION_ATTEMPTS {
            on_fetch
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Box::new({
                    let cache = Arc::clone(&cache);
                    move || cache.invalidate(ORG, Some("u1"))
                }));
        }

        let result =
            futures_executor::block_on(cache.ensure_fresh(ORG, "u1", CredentialScope::User));

        assert!(result.is_err(), "stale credentials are never served");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            MAX_HYDRATION_ATTEMPTS,
            "the retry loop is bounded"
        );
        assert!(
            cache
                .get(ORG, "u1", CredentialScope::User, "anthropic")
                .is_none(),
            "no snapshot invalidated mid-hydration is left serving"
        );

        futures_executor::block_on(cache.ensure_fresh(ORG, "u1", CredentialScope::User))
            .expect("an uncontended hydration after the failure succeeds");
        assert_eq!(calls.load(Ordering::SeqCst), MAX_HYDRATION_ATTEMPTS + 1);
    }

    #[test]
    fn invalidation_of_one_scope_leaves_the_other_scope_hydrating_in_isolation() {
        let (cache, calls, on_fetch) = gated_harness();
        on_fetch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Box::new({
                let cache = Arc::clone(&cache);
                move || cache.invalidate(ORG, Some("u1"))
            }));

        let factory = futures_executor::block_on(join(
            cache.ensure_fresh(ORG, "u1", CredentialScope::User),
            cache.ensure_fresh(ORG, "u1", CredentialScope::Factory),
        ));

        factory
            .1
            .expect("the untouched scope completes its hydration");
        factory
            .0
            .expect("the invalidated scope reauthorizes rather than serving stale");
        assert!(
            calls.load(Ordering::SeqCst) >= 3,
            "each hydration runs against its own store"
        );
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
