//! Pure contract model for Core's `ModelCatalogCache`.
//!
//! The adapter owns gateway calls, build futures, and scheduling. This module
//! makes the observable cache policy deterministic through caller-supplied
//! monotonic milliseconds. A returned build ticket is the shared build future;
//! `finish_build` models its eventual completion. An adapter must keep remote
//! fetches single-flight per gateway and invoke `complete_remote` once per
//! successful/failed fetch; the state machine also reports which fetches need
//! starting, but does not spawn work.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub const CONFIGURED_TTL_MS: u64 = 10_000;
pub const REMOTE_REFRESH_MS: u64 = 300_000;
pub const REMOTE_FAILURE_RETRY_MS: u64 = 60_000;
pub const COLD_FAILURE_RETRY_MS: u64 = 10_000;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Gateway(Arc<str>);

impl Gateway {
    pub fn new(name: impl Into<Arc<str>>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RemoteOutcome {
    Success,
    Failure,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BuildTicket {
    id: u64,
    generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RequestPlan<M> {
    /// Present only when the caller can immediately serve the built value.
    pub cached: Option<Arc<M>>,
    /// Newly due remote fetches; callers must start each and retain it by gateway.
    pub start_remote: Vec<Gateway>,
    /// The in-flight build to await, if this request cannot be served from cache.
    pub build: Option<BuildTicket>,
    /// Cold snapshots that the shared build must await before merging providers.
    pub wait_for_remote: Vec<Gateway>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Snapshot {
    has_providers: bool,
    next_fetch_at: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Built<M> {
    models: Arc<M>,
    built_at: u64,
    remote_version: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct BuildState {
    ticket: BuildTicket,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergedBuild {
    ticket: BuildTicket,
    /// Captured at the merge boundary, before asynchronous model listing.
    pub remote_version: u64,
}

/// Deterministic policy state. Remote membership preserves manager order; the
/// caller supplies current configuration and time to each transition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogCache<M> {
    remote_gateways: Vec<Gateway>,
    snapshots: BTreeMap<Gateway, Snapshot>,
    in_flight: BTreeSet<Gateway>,
    remote_version: u64,
    generation: u64,
    next_ticket: u64,
    build: Option<BuildState>,
    built: Option<Built<M>>,
}

impl<M> CatalogCache<M> {
    pub fn new(remote_gateways: impl IntoIterator<Item = Gateway>) -> Self {
        Self {
            remote_gateways: unique_in_order(remote_gateways),
            snapshots: BTreeMap::new(),
            in_flight: BTreeSet::new(),
            remote_version: 0,
            generation: 0,
            next_ticket: 1,
            build: None,
            built: None,
        }
    }

    /// Applies current manager membership while preserving its insertion order.
    /// Snapshots for removed gateways remain inert, matching Core's maps.
    pub fn configure_remote_gateways(
        &mut self,
        remote_gateways: impl IntoIterator<Item = Gateway>,
    ) {
        self.remote_gateways = unique_in_order(remote_gateways);
    }

    /// Plans a `list()` call. Cold due gateways force a build; warm due gateways
    /// refresh in the background while a fresh built catalog remains servable.
    pub fn request(&mut self, now: u64) -> RequestPlan<M> {
        let due = self.due_gateways(now);
        let cold_due = due
            .iter()
            .filter(|gateway| !self.has_snapshot(gateway))
            .cloned()
            .collect::<Vec<_>>();

        if !cold_due.is_empty() {
            if let Some(build) = &self.build {
                return RequestPlan {
                    cached: None,
                    start_remote: Vec::new(),
                    build: Some(build.ticket),
                    wait_for_remote: Vec::new(),
                };
            }
            let start_remote = self.mark_new_flights(&due);
            let ticket = self.start_build();
            return RequestPlan {
                cached: None,
                start_remote,
                build: Some(ticket),
                wait_for_remote: cold_due,
            };
        }

        let start_remote = self.mark_new_flights(&due);
        if let Some(built) = self.built.as_ref().filter(|built| {
            built.remote_version == self.remote_version
                && elapsed(now, built.built_at) < CONFIGURED_TTL_MS
        }) {
            return RequestPlan {
                cached: Some(Arc::clone(&built.models)),
                start_remote,
                build: None,
                wait_for_remote: Vec::new(),
            };
        }

        if let Some(build) = &self.build {
            return RequestPlan {
                cached: None,
                start_remote,
                build: Some(build.ticket),
                wait_for_remote: Vec::new(),
            };
        }
        let ticket = self.start_build();
        RequestPlan {
            cached: None,
            start_remote,
            build: Some(ticket),
            wait_for_remote: Vec::new(),
        }
    }

    /// Invalidates configured/auth data immediately and makes every remote
    /// snapshot due. Existing completions remain publishable, as in Core.
    pub fn invalidate(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.built = None;
        self.build = None;
        self.snapshots
            .values_mut()
            .for_each(|snapshot| snapshot.next_fetch_at = 0);
    }

    /// Publishes one fetch result. Success means a truthy provider map (including
    /// an empty JS object); failure preserves an available snapshot.
    pub fn complete_remote(&mut self, gateway: &Gateway, outcome: RemoteOutcome, now: u64) {
        self.in_flight.remove(gateway);
        let previous = self
            .snapshots
            .get(gateway)
            .is_some_and(|snapshot| snapshot.has_providers);
        let (has_providers, delay) = match (outcome, previous) {
            (RemoteOutcome::Success, _) => (true, REMOTE_REFRESH_MS),
            (RemoteOutcome::Failure, true) => (true, REMOTE_FAILURE_RETRY_MS),
            (RemoteOutcome::Failure, false) => (false, COLD_FAILURE_RETRY_MS),
        };
        self.snapshots.insert(
            gateway.clone(),
            Snapshot {
                has_providers,
                next_fetch_at: now.saturating_add(delay),
            },
        );
        self.remote_version = self.remote_version.saturating_add(1);
    }

    /// Captures the version at the merge boundary. An invalidated build may
    /// still merge and return its result to its original caller.
    pub fn merged(&self, ticket: BuildTicket) -> MergedBuild {
        MergedBuild {
            ticket,
            remote_version: self.remote_version,
        }
    }

    /// Completes model listing. Old generations cannot repopulate cache or
    /// clear a newer build, but still receive their result.
    pub fn finish_build(&mut self, merged: MergedBuild, now: u64, models: M) -> Arc<M> {
        let models = Arc::new(models);
        if merged.ticket.generation == self.generation {
            self.built = Some(Built {
                models: Arc::clone(&models),
                built_at: now,
                remote_version: merged.remote_version,
            });
        }
        if self
            .build
            .as_ref()
            .is_some_and(|build| build.ticket == merged.ticket)
        {
            self.build = None;
        }
        models
    }

    /// Clears only the failed build still represented by this ticket.
    pub fn fail_build(&mut self, ticket: BuildTicket) {
        if self
            .build
            .as_ref()
            .is_some_and(|build| build.ticket == ticket)
        {
            self.build = None;
        }
    }

    pub fn remote_version(&self) -> u64 {
        self.remote_version
    }

    pub fn in_flight(&self, gateway: &Gateway) -> bool {
        self.in_flight.contains(gateway)
    }

    fn start_build(&mut self) -> BuildTicket {
        let ticket = BuildTicket {
            id: self.next_ticket,
            generation: self.generation,
        };
        self.next_ticket = self.next_ticket.saturating_add(1);
        self.build = Some(BuildState { ticket });
        ticket
    }

    fn due_gateways(&self, now: u64) -> Vec<Gateway> {
        self.remote_gateways
            .iter()
            .filter(|gateway| {
                self.snapshots
                    .get(*gateway)
                    .is_none_or(|snapshot| snapshot.next_fetch_at <= now)
            })
            .cloned()
            .collect()
    }

    fn has_snapshot(&self, gateway: &Gateway) -> bool {
        self.snapshots
            .get(gateway)
            .is_some_and(|snapshot| snapshot.has_providers)
    }

    fn mark_new_flights(&mut self, due: &[Gateway]) -> Vec<Gateway> {
        due.iter()
            .filter(|gateway| self.in_flight.insert((*gateway).clone()))
            .cloned()
            .collect()
    }
}

fn unique_in_order(gateways: impl IntoIterator<Item = Gateway>) -> Vec<Gateway> {
    gateways
        .into_iter()
        .fold(Vec::new(), |mut ordered, gateway| {
            if !ordered.contains(&gateway) {
                ordered.push(gateway);
            }
            ordered
        })
}

fn elapsed(now: u64, then: u64) -> u64 {
    now.saturating_sub(then)
}

#[cfg(test)]
#[allow(clippy::panic, reason = "test helpers fail loudly on missing tickets")]
mod tests {
    use super::*;

    fn remote(name: &str) -> Gateway {
        Gateway::new(name)
    }

    fn complete(cache: &mut CatalogCache<&'static str>, gateway: &Gateway, now: u64) {
        cache.complete_remote(gateway, RemoteOutcome::Success, now);
    }

    #[test]
    fn cold_remote_waits_and_each_gateway_is_single_flight() {
        let gateway = remote("models.dev");
        let mut cache = CatalogCache::<&str>::new([gateway.clone()]);
        let first = cache.request(0);
        assert_eq!(first.start_remote, std::slice::from_ref(&gateway));
        assert_eq!(first.wait_for_remote, std::slice::from_ref(&gateway));
        let second = cache.request(0);
        assert_eq!(second.start_remote, []);
        assert_eq!(second.build, first.build);
        assert_eq!(second.wait_for_remote, []);
        complete(&mut cache, &gateway, 1);
        let Some(ticket) = first.build else {
            panic!("cold build ticket missing")
        };
        let merged = cache.merged(ticket);
        assert_eq!(*cache.finish_build(merged, 2, "cold"), "cold");
    }

    #[test]
    fn configured_ttl_and_remote_stale_while_revalidate_are_independent() {
        let gateway = remote("catalog");
        let mut cache = CatalogCache::<&str>::new([gateway.clone()]);
        let cold = cache.request(0);
        complete(&mut cache, &gateway, 1);
        let Some(ticket) = cold.build else {
            panic!("cold build ticket missing")
        };
        let merged = cache.merged(ticket);
        cache.finish_build(merged, 2, "v1");

        let fresh = cache.request(10_001);
        assert_eq!(fresh.cached.as_deref(), Some(&"v1"));
        assert_eq!(fresh.start_remote, []);

        let refresh_build = cache.request(300_001);
        assert!(refresh_build.cached.is_none());
        assert_eq!(refresh_build.start_remote, std::slice::from_ref(&gateway));
        let Some(refresh_ticket) = refresh_build.build else {
            panic!("refresh build ticket missing")
        };
        let refresh_merge = cache.merged(refresh_ticket);
        cache.finish_build(refresh_merge, 300_001, "v1");
        let stale = cache.request(300_002);
        assert_eq!(stale.cached.as_deref(), Some(&"v1"));
        assert_eq!(stale.start_remote, []);
        cache.complete_remote(&gateway, RemoteOutcome::Failure, 300_003);
        assert!(cache.request(300_004).build.is_some());
        assert_eq!(cache.request(360_003).start_remote, [gateway]);
    }

    #[test]
    fn cold_failure_retries_after_configured_ttl_then_snapshot_failure_after_one_minute() {
        let gateway = remote("catalog");
        let mut cache = CatalogCache::<&str>::new([gateway.clone()]);
        let initial = cache.request(0);
        cache.complete_remote(&gateway, RemoteOutcome::Failure, 4);
        let Some(initial_ticket) = initial.build else {
            panic!("initial build ticket missing")
        };
        let initial_merge = cache.merged(initial_ticket);
        cache.finish_build(initial_merge, 5, "cold-empty");
        assert_eq!(cache.request(10_003).start_remote, []);
        let retry = cache.request(10_004);
        assert_eq!(retry.start_remote, std::slice::from_ref(&gateway));
        let Some(retry_ticket) = retry.build else {
            panic!("retry build ticket missing")
        };
        cache.complete_remote(&gateway, RemoteOutcome::Success, 10_004);
        let retry_merge = cache.merged(retry_ticket);
        cache.finish_build(retry_merge, 10_005, "warm");

        let refresh = cache.request(310_004);
        assert_eq!(refresh.start_remote, std::slice::from_ref(&gateway));
        cache.complete_remote(&gateway, RemoteOutcome::Failure, 310_005);
        assert_eq!(cache.request(370_004).start_remote, []);
        assert_eq!(cache.request(370_005).start_remote, [gateway]);
    }

    #[test]
    fn new_cold_gateway_does_not_start_or_join_remote_work_on_existing_build() {
        let mut cache = CatalogCache::<&str>::new([]);
        let first = cache.request(0);
        let Some(ticket) = first.build else {
            panic!("build ticket missing")
        };
        cache.configure_remote_gateways([remote("late-cold")]);

        let second = cache.request(1);

        assert_eq!(second.build, Some(ticket));
        assert!(second.start_remote.is_empty());
        assert!(second.wait_for_remote.is_empty());
        let merged = cache.merged(ticket);
        assert_eq!(
            *cache.finish_build(merged, 2, "original-build"),
            "original-build"
        );
    }

    #[test]
    fn valid_built_catalog_precedes_joining_build_after_cold_gateway_is_removed() {
        let mut cache = CatalogCache::<&str>::new([]);
        let initial = cache.request(0);
        let Some(initial_ticket) = initial.build else {
            panic!("initial build ticket missing")
        };
        cache.finish_build(cache.merged(initial_ticket), 1, "old-built");

        let late_remote = remote("late-remote");
        cache.configure_remote_gateways([late_remote.clone()]);
        let pending = cache.request(2);
        let Some(pending_ticket) = pending.build else {
            panic!("pending build ticket missing")
        };
        assert_eq!(pending.start_remote, std::slice::from_ref(&late_remote));

        cache.configure_remote_gateways([]);
        let during_build = cache.request(3);

        assert_eq!(during_build.cached.as_deref(), Some(&"old-built"));
        assert_eq!(during_build.build, None);
        assert!(during_build.start_remote.is_empty());
        assert_eq!(cache.merged(pending_ticket).ticket, pending_ticket);
    }

    #[test]
    fn due_remote_start_order_matches_manager_gateway_order() {
        let first = remote("z-first");
        let second = remote("a-second");
        let mut cache = CatalogCache::<&str>::new([first.clone(), second.clone(), first.clone()]);

        let plan = cache.request(0);

        assert_eq!(plan.start_remote, [first.clone(), second.clone()]);
        assert_eq!(plan.wait_for_remote, [first, second]);
    }

    #[test]
    fn rejected_build_clears_only_its_matching_ticket() {
        let mut cache = CatalogCache::<&str>::new([]);
        let Some(first) = cache.request(0).build else {
            panic!("first build ticket missing")
        };
        cache.fail_build(first);
        let Some(second) = cache.request(1).build else {
            panic!("second build ticket missing")
        };
        cache.fail_build(first);
        assert_eq!(cache.request(2).build, Some(second));
        cache.fail_build(second);
        assert_ne!(cache.request(3).build, Some(second));
    }

    #[test]
    fn newly_configured_remote_gateway_requires_a_cold_snapshot() {
        let mut cache = CatalogCache::<&str>::new([]);
        let Some(ticket) = cache.request(0).build else {
            panic!("build ticket missing")
        };
        let merged = cache.merged(ticket);
        cache.finish_build(merged, 0, "old");
        let gateway = remote("new-remote");
        cache.configure_remote_gateways([gateway.clone()]);
        let plan = cache.request(1);
        assert_eq!(plan.start_remote, std::slice::from_ref(&gateway));
        assert_eq!(plan.wait_for_remote, [gateway]);
        assert!(plan.build.is_some());
    }

    #[test]
    fn invalidation_rebuilds_and_pre_invalidation_build_cannot_overwrite_newer_state() {
        let mut cache = CatalogCache::<&str>::new([]);
        let old = cache.request(0).build;
        let Some(old_ticket) = old else {
            panic!("build ticket missing")
        };
        cache.invalidate();
        let old_merge = cache.merged(old_ticket);
        let fresh = cache.request(1).build;
        assert_ne!(fresh, old);
        let Some(new_ticket) = fresh else {
            panic!("new ticket missing")
        };
        let new_merge = cache.merged(new_ticket);
        cache.finish_build(old_merge, 2, "old");
        assert_eq!(cache.request(2).build, Some(new_ticket));
        cache.finish_build(new_merge, 3, "new");
        assert_eq!(cache.request(4).cached.as_deref(), Some(&"new"));
    }

    #[test]
    fn remote_completion_during_model_build_invalidates_that_build_on_next_request() {
        let gateway = remote("catalog");
        let mut cache = CatalogCache::<&str>::new([gateway.clone()]);
        let cold = cache.request(0);
        complete(&mut cache, &gateway, 1);
        let Some(cold_ticket) = cold.build else {
            panic!("cold build ticket missing")
        };
        let cold_merge = cache.merged(cold_ticket);
        cache.finish_build(cold_merge, 2, "v1");

        let build_plan = cache.request(300_001);
        let Some(ticket) = build_plan.build else {
            panic!("refresh build ticket missing")
        };
        let merged_before_completion = cache.merged(ticket);
        cache.complete_remote(&gateway, RemoteOutcome::Success, 300_002);
        cache.finish_build(merged_before_completion, 300_003, "built-on-old-snapshot");
        assert!(cache.request(300_004).build.is_some());
    }
}
