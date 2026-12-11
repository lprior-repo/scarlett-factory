//! `indexNewObservationGroups` (`dist/src-CHDmfrJu.js:34151`): transient retry, non-transient
//! failure, and per-group failure isolation, driven by a scripted in-memory indexer.

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    future::{Future, ready},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use mastra_memory::om::observation_groups::ObservationGroup;
use mastra_om::observe::index::{
    GroupToIndex, IndexEntry, IndexSummary, ObservationIndexer, RetryPolicy,
    index_new_observation_groups,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct FakeError {
    message: String,
    transient: bool,
}

impl fmt::Display for FakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Plays back a per-group script of results; a group with no script succeeds.
/// One `index` call as the indexer received it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Call {
    group_id: String,
    text: String,
    range: String,
    thread_id: String,
    resource_id: String,
    observed_at: String,
    record_id: String,
}

#[derive(Default)]
struct ScriptedIndexer {
    scripts: Mutex<HashMap<String, VecDeque<Result<(), FakeError>>>>,
    calls: Mutex<Vec<Call>>,
}

impl ScriptedIndexer {
    fn script(&self, group_id: &str, results: Vec<Result<(), FakeError>>) {
        lock(&self.scripts).insert(group_id.to_owned(), results.into());
    }

    fn calls_for(&self, group_id: &str) -> usize {
        lock(&self.calls)
            .iter()
            .filter(|call| call.group_id == group_id)
            .count()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ObservationIndexer for ScriptedIndexer {
    type Error = FakeError;

    fn index(&self, entry: IndexEntry<'_>) -> impl Future<Output = Result<(), FakeError>> + Send {
        lock(&self.calls).push(Call {
            group_id: entry.group_id.to_owned(),
            text: entry.text.to_owned(),
            range: entry.range.to_owned(),
            thread_id: entry.thread_id.to_owned(),
            resource_id: entry.resource_id.to_owned(),
            observed_at: entry.observed_at.to_owned(),
            record_id: entry.record_id.to_owned(),
        });
        let next = lock(&self.scripts)
            .get_mut(entry.group_id)
            .and_then(VecDeque::pop_front)
            .unwrap_or(Ok(()));
        ready(next)
    }

    fn is_transient(&self, error: &FakeError) -> bool {
        error.transient
    }
}

fn transient(message: &str) -> FakeError {
    FakeError {
        message: message.to_owned(),
        transient: true,
    }
}

fn permanent(message: &str) -> FakeError {
    FakeError {
        message: message.to_owned(),
        transient: false,
    }
}

/// Retries with no delay, so the tests stay deterministic and fast.
fn fast_policy(max_retries: u32) -> RetryPolicy {
    RetryPolicy {
        max_retries,
        initial_delay: Duration::ZERO,
        backoff_factor: 2,
        max_delay: Duration::ZERO,
    }
}

fn group(id: &str) -> ObservationGroup {
    ObservationGroup {
        id: id.to_owned(),
        range: format!("range-{id}"),
        kind: None,
        content: format!("content-{id}"),
    }
}

async fn index(
    indexer: &ScriptedIndexer,
    groups: &[ObservationGroup],
    resource_id: &str,
    policy: RetryPolicy,
) -> IndexSummary {
    let items: Vec<GroupToIndex<'_>> = groups
        .iter()
        .map(|group| GroupToIndex {
            group,
            thread_id: "thread-1",
            observed_at: "2026-12-07T00:00:00Z",
        })
        .collect();
    index_new_observation_groups(indexer, &items, resource_id, "record-7", policy).await
}

#[tokio::test]
async fn transient_failure_is_retried_until_the_write_lands() {
    let indexer = ScriptedIndexer::default();
    indexer.script("g1", vec![Err(transient("busy")), Err(transient("busy"))]);
    let groups = [group("g1")];

    let summary = index(&indexer, &groups, "resource-1", fast_policy(3)).await;

    assert_eq!(summary.failed, 0);
    assert_eq!(summary.first_error, None);
    assert_eq!(indexer.calls_for("g1"), 3);
}

#[tokio::test]
async fn non_transient_failure_is_not_retried() {
    let indexer = ScriptedIndexer::default();
    indexer.script("g1", vec![Err(permanent("bad vector"))]);
    let groups = [group("g1")];

    let summary = index(&indexer, &groups, "resource-1", fast_policy(3)).await;

    assert_eq!(indexer.calls_for("g1"), 1);
    assert_eq!(summary.total, 1);
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.first_error.as_deref(), Some("bad vector"));
}

#[tokio::test]
async fn transient_failure_gives_up_after_max_retries() {
    let indexer = ScriptedIndexer::default();
    indexer.script("g1", (0..10).map(|_| Err(transient("down"))).collect());
    let groups = [group("g1")];

    let summary = index(&indexer, &groups, "resource-1", fast_policy(2)).await;

    assert_eq!(indexer.calls_for("g1"), 3, "one attempt plus two retries");
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.first_error.as_deref(), Some("down"));
}

#[tokio::test]
async fn one_failing_group_does_not_stop_the_others() {
    let indexer = ScriptedIndexer::default();
    indexer.script("bad", vec![Err(permanent("rejected"))]);
    let groups = [group("bad"), group("good")];

    let summary = index(&indexer, &groups, "resource-1", fast_policy(3)).await;

    assert_eq!(indexer.calls_for("good"), 1);
    assert_eq!(summary.total, 2);
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.first_error.as_deref(), Some("rejected"));
}

#[tokio::test]
async fn each_entry_carries_the_group_thread_resource_and_generation() {
    let indexer = ScriptedIndexer::default();
    let groups = [group("g1")];

    let summary = index(&indexer, &groups, "resource-1", fast_policy(0)).await;

    assert_eq!(summary.failed, 0);
    let calls = lock(&indexer.calls).clone();
    assert_eq!(
        calls,
        vec![Call {
            group_id: "g1".to_owned(),
            text: "content-g1".to_owned(),
            range: "range-g1".to_owned(),
            thread_id: "thread-1".to_owned(),
            resource_id: "resource-1".to_owned(),
            observed_at: "2026-12-07T00:00:00Z".to_owned(),
            record_id: "record-7".to_owned(),
        }]
    );
}

#[tokio::test]
async fn nothing_is_written_without_a_resource_id() {
    let indexer = ScriptedIndexer::default();
    let groups = [group("g1")];

    let summary = index(&indexer, &groups, "", fast_policy(3)).await;

    assert_eq!(summary, IndexSummary::default());
    assert_eq!(indexer.calls_for("g1"), 0);
}

#[tokio::test]
async fn nothing_is_written_for_an_empty_batch() {
    let indexer = ScriptedIndexer::default();

    let summary = index(&indexer, &[], "resource-1", fast_policy(3)).await;

    assert_eq!(summary, IndexSummary::default());
    assert!(lock(&indexer.calls).is_empty());
}

#[tokio::test]
async fn default_policy_matches_the_dist_retry_budget() {
    let policy = RetryPolicy::default();

    assert_eq!(policy.max_retries, 8);
    assert_eq!(policy.initial_delay, Duration::from_millis(1_000));
    assert_eq!(policy.backoff_factor, 2);
    assert_eq!(policy.max_delay, Duration::from_millis(120_000));
}
