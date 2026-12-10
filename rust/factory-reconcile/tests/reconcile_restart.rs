//! Restart fixture for the always-on reconcile worker: two worker instances over one shared lease
//! and one shared store converge without duplicate mutations, and a stop drains the sweep in
//! flight. The store records every `sync_card` write so a duplicated mutation is observable.

use std::collections::{BTreeMap, HashMap};
use std::future::pending;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use serde_json::{Map, Value, json};

use factory_reconcile::card::Card;
use factory_reconcile::issue_reconcile_worker::{
    Clock as WorkerClock, IssueReconcileWorker, LeaseProvider, Reconcile, TickOutcome,
};
use factory_reconcile::issue_reconciler::{
    Clock as ReconcileClock, IssueIntake, IssueReconciler, ReconcilePolicy, ReconcileSummary,
    StorageCards, WorkItemStore,
};
use factory_reconcile::kept_cards::{KeptStorage, Project, Scope};

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Default)]
struct InMemoryStore {
    inner: Arc<Mutex<StoreState>>,
}

#[derive(Default)]
struct StoreState {
    projects: Vec<Project>,
    cards: HashMap<String, Card>,
    writes: Vec<(String, BTreeMap<String, Option<Value>>)>,
}

impl InMemoryStore {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(StoreState::default())),
        }
    }

    fn seed(&self, projects: Vec<Project>, cards: Vec<Card>) {
        let mut state = lock(&self.inner);
        state.projects = projects;
        for card in cards {
            state.cards.insert(card.id.clone(), card);
        }
    }

    fn write_count(&self, card_id: &str) -> usize {
        let state = lock(&self.inner);
        state
            .writes
            .iter()
            .filter(|(id, _)| id == card_id)
            .count()
    }

    fn total_writes(&self) -> usize {
        lock(&self.inner).writes.len()
    }
}

#[async_trait]
impl KeptStorage for InMemoryStore {
    type Card = Card;

    async fn list_projects(&self) -> Result<Vec<Project>, String> {
        Ok(lock(&self.inner).projects.clone())
    }

    async fn list_shared_cards(&self, scope: &Scope) -> Result<Vec<Card>, String> {
        let state = lock(&self.inner);
        Ok(state
            .cards
            .values()
            .filter(|card| card.factory_project_id == scope.factory_project_id)
            .cloned()
            .collect())
    }
}

#[async_trait]
impl WorkItemStore for InMemoryStore {
    async fn get(&self, org_id: &str, id: &str) -> Result<Option<Card>, String> {
        let _ = org_id;
        Ok(lock(&self.inner).cards.get(id).cloned())
    }

    async fn sync_card(
        &self,
        org_id: &str,
        id: &str,
        user_id: &str,
        metadata: BTreeMap<String, Option<Value>>,
    ) -> Result<(), String> {
        let _ = (org_id, user_id);
        let mut state = lock(&self.inner);
        state.writes.push((id.to_owned(), metadata.clone()));
        if let Some(card) = state.cards.get_mut(id) {
            for (key, value) in metadata {
                match value {
                    Some(value) => {
                        card.metadata.insert(key, value);
                    }
                    None => {
                        card.metadata.remove(&key);
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct SharedLeases {
    held: Mutex<HashMap<String, String>>,
}

#[async_trait]
impl LeaseProvider for &SharedLeases {
    async fn acquire_lease(&self, key: &str, owner: &str, ttl_ms: f64) -> Result<bool, String> {
        let _ = ttl_ms;
        let mut held = lock(&self.held);
        match held.get(key) {
            Some(held_owner) if held_owner == owner => Ok(true),
            Some(_) => Ok(false),
            None => {
                held.insert(key.to_owned(), owner.to_owned());
                Ok(true)
            }
        }
    }

    async fn renew_lease(&self, key: &str, owner: &str, ttl_ms: f64) -> Result<bool, String> {
        let _ = ttl_ms;
        let held = lock(&self.held);
        Ok(held.get(key).is_some_and(|held_owner| held_owner == owner))
    }

    async fn release_lease(&self, key: &str, owner: &str) -> Result<(), String> {
        let mut held = lock(&self.held);
        if held.get(key).is_some_and(|held_owner| held_owner == owner) {
            held.remove(key);
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
struct SeedIntake {
    dispatches: HashMap<String, Value>,
    issues: HashMap<String, Value>,
}

impl SeedIntake {
    fn new() -> Self {
        Self {
            dispatches: HashMap::from([
                ("ext-1".to_owned(), json!({"issueId": "issue-1"})),
                ("ext-2".to_owned(), json!({"issueId": "issue-2"})),
            ]),
            issues: HashMap::from([
                (
                    "issue-1".to_owned(),
                    json!({"id": "issue-1", "stateType": "started"}),
                ),
                (
                    "issue-2".to_owned(),
                    json!({"id": "issue-2", "stateType": "started"}),
                ),
            ]),
        }
    }
}

#[async_trait]
impl IssueIntake for SeedIntake {
    async fn resolve_intake_dispatch(
        &self,
        org_id: &str,
        external_source: &Value,
    ) -> Result<Option<Value>, String> {
        let _ = org_id;
        let external_id = external_source.get("externalId").and_then(Value::as_str);
        Ok(external_id.and_then(|id| self.dispatches.get(id).cloned()))
    }

    async fn get_issue(&self, request: &Value) -> Result<Option<Value>, String> {
        let issue_id = request.get("issueId").and_then(Value::as_str);
        Ok(issue_id.and_then(|id| self.issues.get(id).cloned()))
    }
}

#[derive(Clone, Default)]
struct SeedPolicy;

#[async_trait]
impl ReconcilePolicy for SeedPolicy {
    fn matches(&self, card: &Card, target: &Value) -> Result<bool, String> {
        let _ = (card, target);
        Ok(true)
    }

    fn is_terminal(&self, card: &Card) -> Result<bool, String> {
        let _ = card;
        Ok(false)
    }

    async fn metadata(
        &self,
        card: &Card,
        issue: &Value,
        resolved: &Value,
    ) -> Result<Map<String, Value>, String> {
        let _ = (card, resolved);
        Ok(
            [(
                "externalState".to_owned(),
                issue.get("stateType").cloned().unwrap_or(Value::Null),
            )]
            .into_iter()
            .collect(),
        )
    }
}

#[derive(Clone, Default)]
struct TestClock {
    now: Arc<Mutex<f64>>,
}

impl TestClock {
    fn new(now: f64) -> Self {
        Self {
            now: Arc::new(Mutex::new(now)),
        }
    }
}

impl ReconcileClock for TestClock {
    fn now_ms(&self) -> i64 {
        *lock(&self.now) as i64
    }
}

#[async_trait]
impl WorkerClock for TestClock {
    fn now_ms(&self) -> f64 {
        *lock(&self.now)
    }

    async fn sleep(&self, ms: f64) {
        tokio::task::yield_now().await;
        *lock(&self.now) += ms;
    }
}

type FixtureReconciler = IssueReconciler<
    StorageCards<InMemoryStore>,
    InMemoryStore,
    SeedIntake,
    SeedPolicy,
    TestClock,
>;

struct ReconcilerSweep {
    reconciler: FixtureReconciler,
}

#[async_trait]
impl Reconcile for ReconcilerSweep {
    async fn reconcile(&self) -> Result<ReconcileSummary, String> {
        self.reconciler.run(None).await
    }
}

struct YieldingSweep {
    reconciler: FixtureReconciler,
    yields: usize,
}

#[async_trait]
impl Reconcile for YieldingSweep {
    async fn reconcile(&self) -> Result<ReconcileSummary, String> {
        for _ in 0..self.yields {
            tokio::task::yield_now().await;
        }
        self.reconciler.run(None).await
    }
}

fn seed() -> (InMemoryStore, SeedIntake, SeedPolicy, TestClock, SharedLeases) {
    let store = InMemoryStore::new();
    store.seed(
        vec![Project {
            org_id: "org-1".to_owned(),
            id: "proj-1".to_owned(),
        }],
        vec![
            Card {
                id: "card-1".to_owned(),
                factory_project_id: "proj-1".to_owned(),
                external_source: Some(json!({
                    "integrationId": "linear",
                    "type": "issue",
                    "externalId": "ext-1"
                })),
                metadata: Map::new(),
                work_item_metadata: Map::new(),
                stages: vec!["phase-1".to_owned()],
                board: None,
            },
            Card {
                id: "card-2".to_owned(),
                factory_project_id: "proj-1".to_owned(),
                external_source: Some(json!({
                    "integrationId": "linear",
                    "type": "issue",
                    "externalId": "ext-2"
                })),
                metadata: Map::new(),
                work_item_metadata: Map::new(),
                stages: vec!["phase-1".to_owned()],
                board: None,
            },
        ],
    );
    (
        store,
        SeedIntake::new(),
        SeedPolicy,
        TestClock::new(0.0),
        SharedLeases::default(),
    )
}

fn build_reconciler(
    store: &InMemoryStore,
    intake: &SeedIntake,
    policy: &SeedPolicy,
    clock: &TestClock,
) -> FixtureReconciler {
    let cards = StorageCards::new(store.clone());
    IssueReconciler::new(
        "linear",
        cards,
        store.clone(),
        intake.clone(),
        policy.clone(),
        clock.clone(),
    )
}

#[tokio::test]
async fn two_workers_converge_without_duplicate_mutations() -> Result<(), String> {
    let (store, intake, policy, clock, leases) = seed();

    let reconciler_a = build_reconciler(&store, &intake, &policy, &clock);
    let worker_a = IssueReconcileWorker::new(
        "linear",
        Some(300_000.0),
        "worker-a",
        &leases,
        ReconcilerSweep {
            reconciler: reconciler_a,
        },
        clock.clone(),
    )?;
    let outcome_a = worker_a.tick().await;

    let reconciler_b = build_reconciler(&store, &intake, &policy, &clock);
    let worker_b = IssueReconcileWorker::new(
        "linear",
        Some(300_000.0),
        "worker-b",
        &leases,
        ReconcilerSweep {
            reconciler: reconciler_b,
        },
        clock.clone(),
    )?;
    let outcome_b = worker_b.tick().await;

    assert!(
        matches!(outcome_a, TickOutcome::Swept { .. }),
        "first worker must sweep, got {outcome_a:?}"
    );
    assert!(
        matches!(outcome_b, TickOutcome::Swept { .. }),
        "second worker must sweep, got {outcome_b:?}"
    );
    assert_eq!(store.write_count("card-1"), 1, "card-1 written twice");
    assert_eq!(store.write_count("card-2"), 1, "card-2 written twice");
    assert_eq!(store.total_writes(), 2, "unexpected total write count");
    Ok(())
}

#[tokio::test]
async fn restart_after_shutdown_converges_without_duplicate_mutations() -> Result<(), String> {
    let (store, intake, policy, clock, leases) = seed();

    let reconciler_a = build_reconciler(&store, &intake, &policy, &clock);
    let worker_a = IssueReconcileWorker::new(
        "linear",
        Some(300_000.0),
        "worker-a",
        &leases,
        ReconcilerSweep {
            reconciler: reconciler_a,
        },
        clock.clone(),
    )?;
    let mut outcomes_a = Vec::new();
    worker_a
        .run(pending::<()>(), |outcome| {
            outcomes_a.push(outcome);
            worker_a.stop();
        })
        .await;

    let reconciler_b = build_reconciler(&store, &intake, &policy, &clock);
    let worker_b = IssueReconcileWorker::new(
        "linear",
        Some(300_000.0),
        "worker-b",
        &leases,
        ReconcilerSweep {
            reconciler: reconciler_b,
        },
        clock.clone(),
    )?;
    let mut outcomes_b = Vec::new();
    worker_b
        .run(pending::<()>(), |outcome| {
            outcomes_b.push(outcome);
            worker_b.stop();
        })
        .await;

    assert_eq!(outcomes_a.len(), 1, "first worker swept more than once");
    assert_eq!(outcomes_b.len(), 1, "second worker swept more than once");
    assert!(matches!(outcomes_a[0], TickOutcome::Swept { .. }));
    assert!(matches!(outcomes_b[0], TickOutcome::Swept { .. }));
    assert!(!worker_a.is_running());
    assert!(!worker_b.is_running());
    assert_eq!(store.write_count("card-1"), 1, "card-1 written twice");
    assert_eq!(store.write_count("card-2"), 1, "card-2 written twice");
    assert_eq!(store.total_writes(), 2, "unexpected total write count");
    Ok(())
}

#[tokio::test]
async fn shutdown_drains_the_sweep_in_flight() -> Result<(), String> {
    let (store, intake, policy, clock, leases) = seed();

    let reconciler = build_reconciler(&store, &intake, &policy, &clock);
    let worker = IssueReconcileWorker::new(
        "linear",
        Some(300_000.0),
        "worker-a",
        &leases,
        YieldingSweep {
            reconciler,
            yields: 3,
        },
        clock.clone(),
    )?;
    let mut outcomes = Vec::new();
    worker
        .run(pending::<()>(), |outcome| {
            outcomes.push(outcome);
            assert!(worker.stop(), "a sweep must be drainable");
        })
        .await;

    assert_eq!(outcomes.len(), 1, "stop must not schedule another sweep");
    assert!(matches!(outcomes[0], TickOutcome::Swept { .. }));
    assert!(!worker.is_running());
    assert_eq!(store.write_count("card-1"), 1);
    assert_eq!(store.write_count("card-2"), 1);
    Ok(())
}