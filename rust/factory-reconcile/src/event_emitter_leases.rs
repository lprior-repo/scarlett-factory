//! Port of the lease methods of `EventEmitterPubSub` in `@mastra/core` (`dist/output-helpers-*.js`):
//! `acquireLease`, `renewLease` and `releaseLease` over an in-process `Map` keyed by lease key.
//!
//! The lease lives in this process only: two processes each hold their own table and both can
//! acquire the same key. That is the original's scope (`events/event-emitter/index.d.ts`).
//!
//! One table belongs to one provider. [`Clone`] shares it, so a worker and the code that hands it
//! leases see the same leases, as the JavaScript pubsub instance does. Two providers from
//! [`EventEmitterLeaseProvider::new`] never see each other's leases.
//!
//! Time comes from a now-closure. [`EventEmitterLeaseProvider::new`] reads the wall clock; tests
//! pass a virtual clock. A lease is live while `expires_at > now`, so the instant `expires_at`
//! itself is already expired, as in the original.
//!
//! `getLeaseOwner` and `transferLease` are not ported: the factory workers call only acquire,
//! renew and release.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;

use crate::issue_reconcile_worker::LeaseProvider;

#[derive(Clone, Debug, PartialEq)]
struct Lease {
    owner: String,
    expires_at: f64,
}

type NowMs = Arc<dyn Fn() -> f64 + Send + Sync>;

/// The in-process lease table of one `EventEmitterPubSub` instance behind [`LeaseProvider`].
#[derive(Clone)]
pub struct EventEmitterLeaseProvider {
    leases: Arc<Mutex<HashMap<String, Lease>>>,
    now_ms: NowMs,
}

impl EventEmitterLeaseProvider {
    /// A new, empty table that reads the wall clock.
    pub fn new() -> Self {
        Self::with_clock(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0.0, |elapsed| elapsed.as_millis() as f64)
        })
    }

    /// A new, empty table that reads time from `now_ms`, in epoch milliseconds.
    pub fn with_clock(now_ms: impl Fn() -> f64 + Send + Sync + 'static) -> Self {
        Self {
            leases: Arc::new(Mutex::new(HashMap::new())),
            now_ms: Arc::new(now_ms),
        }
    }

    fn table(&self) -> MutexGuard<'_, HashMap<String, Lease>> {
        self.leases.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for EventEmitterLeaseProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl LeaseProvider for EventEmitterLeaseProvider {
    /// Takes the lease unless another owner holds a live one. The same owner always takes it,
    /// and an expired lease is taken by anyone.
    async fn acquire_lease(&self, key: &str, owner: &str, ttl_ms: f64) -> Result<bool, String> {
        let mut table = self.table();
        let now = (self.now_ms)();
        let held_by_other = table
            .get(key)
            .is_some_and(|existing| existing.expires_at > now && existing.owner != owner);
        if held_by_other {
            return Ok(false);
        }
        table.insert(
            key.to_owned(),
            Lease {
                owner: owner.to_owned(),
                expires_at: now + ttl_ms,
            },
        );
        Ok(true)
    }

    /// Extends a live lease held by `owner`. A wrong owner, a missing lease or an expired one
    /// gives `false` and changes nothing.
    async fn renew_lease(&self, key: &str, owner: &str, ttl_ms: f64) -> Result<bool, String> {
        let mut table = self.table();
        let now = (self.now_ms)();
        match table.get_mut(key) {
            Some(lease) if lease.owner == owner && lease.expires_at > now => {
                lease.expires_at = (self.now_ms)() + ttl_ms;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Drops the lease only when `owner` holds it. Releasing a missing or foreign lease is a no-op.
    async fn release_lease(&self, key: &str, owner: &str) -> Result<(), String> {
        let mut table = self.table();
        if table.get(key).is_some_and(|lease| lease.owner == owner) {
            table.remove(key);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Every clock read must happen while the table lock is held. A read taken before the lock
    /// lets another acquirer change the table between the time read and the lease check.
    #[tokio::test(flavor = "current_thread")]
    async fn clock_is_read_only_inside_the_table_lock() {
        let leases: Arc<Mutex<HashMap<String, Lease>>> = Arc::new(Mutex::new(HashMap::new()));
        let probe = Arc::clone(&leases);
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&reads);
        let provider = EventEmitterLeaseProvider {
            leases,
            now_ms: Arc::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                assert!(
                    probe.try_lock().is_err(),
                    "clock read outside the table lock"
                );
                1_000.0
            }),
        };

        assert_eq!(provider.acquire_lease("k", "a", 100.0).await, Ok(true));
        assert_eq!(provider.renew_lease("k", "a", 100.0).await, Ok(true));
        assert_eq!(provider.release_lease("k", "a").await, Ok(()));
        assert!(reads.load(Ordering::SeqCst) > 0);
    }

    #[test]
    fn production_clock_reads_whole_milliseconds() {
        let provider = EventEmitterLeaseProvider::new();
        assert_eq!((provider.now_ms)().fract(), 0.0);
    }
}
