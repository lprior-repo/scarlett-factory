//! Fake-clock tests for `issue_reconcile_worker`: the timer state machine, lease gating, sweep
//! outcomes, renewal, rerun and drain. Virtual time: a `sleep` yields once, then advances the
//! clock by the requested millis, so sweep times are exact.

use std::future::pending;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use factory_reconcile::issue_reconcile_worker::{
    Clock, IssueReconcileWorker, LeaseProvider, LoopState, Reconcile, TickOutcome,
};
use factory_reconcile::issue_reconciler::ReconcileSummary;

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct VirtualClock {
    now: Mutex<f64>,
    sweep_starts: Mutex<Vec<f64>>,
}

#[async_trait]
impl Clock for &VirtualClock {
    fn now_ms(&self) -> f64 {
        *lock(&self.now)
    }

    async fn sleep(&self, ms: f64) {
        tokio::task::yield_now().await;
        *lock(&self.now) += ms;
    }
}

/// Scripted lease provider that records every call in order.
#[derive(Default)]
struct FakeLeases {
    acquire: Option<Result<bool, String>>,
    renew_fails: bool,
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl LeaseProvider for &FakeLeases {
    async fn acquire_lease(&self, key: &str, owner: &str, ttl_ms: f64) -> Result<bool, String> {
        lock(&self.calls).push(format!("acquire {key} {owner} {ttl_ms}"));
        self.acquire.clone().unwrap_or(Ok(true))
    }

    async fn renew_lease(&self, key: &str, owner: &str, ttl_ms: f64) -> Result<bool, String> {
        lock(&self.calls).push(format!("renew {key} {owner} {ttl_ms}"));
        if self.renew_fails {
            Err("renew down".to_owned())
        } else {
            Ok(true)
        }
    }

    async fn release_lease(&self, key: &str, owner: &str) -> Result<(), String> {
        lock(&self.calls).push(format!("release {key} {owner}"));
        Ok(())
    }
}

/// Scripted sweep: records the virtual time it started at. `sweep_ms` is virtual time the sweep
/// itself spends, during which renewal runs.
struct FakeReconcile<'a> {
    clock: &'a VirtualClock,
    outcome: Result<ReconcileSummary, String>,
    yields: usize,
}

#[async_trait]
impl Reconcile for FakeReconcile<'_> {
    async fn reconcile(&self) -> Result<ReconcileSummary, String> {
        lock(&self.clock.sweep_starts).push(self.clock.now_ms());
        for _ in 0..self.yields {
            tokio::task::yield_now().await;
        }
        self.outcome.clone()
    }
}

fn summary(checked: usize) -> ReconcileSummary {
    ReconcileSummary {
        projects: 1,
        checked,
        updated: 0,
        closed: 0,
        missing: 0,
        failed: 0,
        errors: Vec::new(),
    }
}

fn reconcile<'a>(
    clock: &'a VirtualClock,
    outcome: Result<ReconcileSummary, String>,
    yields: usize,
) -> FakeReconcile<'a> {
    FakeReconcile {
        clock,
        outcome,
        yields,
    }
}

#[test]
fn start_schedules_first_sweep_now_and_then_interval() {
    let mut state = LoopState::new(300_000.0);
    state.start(1_000.0);
    assert_eq!(state.next_due(), Some(1_000.0));
    assert!(state.begin_tick(1_000.0));
    assert!(state.is_in_flight());
    state.finish_tick(1_500.0);
    assert_eq!(state.next_due(), Some(301_500.0));
}

#[test]
fn begin_tick_waits_for_due_time() {
    let mut state = LoopState::new(300_000.0);
    state.start(0.0);
    assert!(state.begin_tick(0.0));
    state.finish_tick(10.0);
    assert!(!state.begin_tick(299_999.0));
    assert!(state.begin_tick(300_010.0));
}

#[test]
fn request_run_during_sweep_runs_again_immediately_after() {
    let mut state = LoopState::new(300_000.0);
    state.start(0.0);
    assert!(state.begin_tick(0.0));
    state.request_run(5.0);
    state.finish_tick(20.0);
    assert_eq!(state.next_due(), Some(20.0));
}

#[test]
fn request_run_while_waiting_reschedules_to_now() {
    let mut state = LoopState::new(300_000.0);
    state.start(0.0);
    assert!(state.begin_tick(0.0));
    state.finish_tick(0.0);
    state.request_run(42.0);
    assert_eq!(state.next_due(), Some(42.0));
}

#[test]
fn request_run_while_stopped_does_nothing() {
    let mut state = LoopState::new(300_000.0);
    state.request_run(0.0);
    assert_eq!(state.next_due(), None);
    assert!(!state.is_running());
}

#[test]
fn stop_cancels_pending_timer_and_reports_no_sweep_in_flight() {
    let mut state = LoopState::new(300_000.0);
    state.start(0.0);
    assert!(!state.stop());
    assert_eq!(state.next_due(), None);
    assert!(!state.begin_tick(1e12));
}

#[test]
fn stop_during_sweep_reports_drain_and_schedules_nothing_after() {
    let mut state = LoopState::new(300_000.0);
    state.start(0.0);
    assert!(state.begin_tick(0.0));
    assert!(state.stop());
    state.request_run(1.0);
    state.finish_tick(2.0);
    assert_eq!(state.next_due(), None);
    assert!(!state.is_running());
}

#[test]
fn second_start_while_running_keeps_the_schedule() {
    let mut state = LoopState::new(300_000.0);
    state.start(0.0);
    state.start(50.0);
    assert_eq!(state.next_due(), Some(0.0));
}

#[test]
fn interval_must_be_finite_and_positive() {
    let clock = VirtualClock::default();
    let leases = FakeLeases::default();
    for interval in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let built = IssueReconcileWorker::new(
            "jira",
            Some(interval),
            "owner",
            &leases,
            reconcile(&clock, Ok(summary(0)), 0),
            &clock,
        );
        assert!(matches!(
            built,
            Err(ref message) if message == "jira issue reconcile interval must be a positive number."
        ));
    }
}

#[test]
fn lease_ttl_is_at_least_thirty_seconds_and_three_intervals() {
    let clock = VirtualClock::default();
    let leases = FakeLeases::default();
    let build = |interval| {
        IssueReconcileWorker::new(
            "jira",
            interval,
            "owner",
            &leases,
            reconcile(&clock, Ok(summary(0)), 0),
            &clock,
        )
    };
    let short = build(Some(5_000.0));
    assert!(matches!(&short, Ok(worker) if worker.lease_ttl_ms() == 30_000.0));
    let default = build(None);
    assert!(matches!(&default, Ok(worker)
        if worker.lease_ttl_ms() == 900_000.0
            && worker.name() == "jira-issue-reconcile"
            && worker.lease_key() == "jira:issue-reconcile"));
}

fn build<'a>(
    clock: &'a VirtualClock,
    leases: &'a FakeLeases,
    sweeps: FakeReconcile<'a>,
) -> Result<IssueReconcileWorker<&'a FakeLeases, FakeReconcile<'a>, &'a VirtualClock>, String> {
    IssueReconcileWorker::new("jira", Some(300_000.0), "owner", leases, sweeps, clock)
}

fn outcome_kinds(outcomes: &[TickOutcome]) -> Vec<&'static str> {
    outcomes
        .iter()
        .map(|outcome| match outcome {
            TickOutcome::NotAcquired => "not-acquired",
            TickOutcome::Swept { .. } => "swept",
            TickOutcome::Failed { .. } => "failed",
        })
        .collect()
}

#[tokio::test]
async fn sweeps_run_on_schedule_and_stop_ends_the_loop() -> Result<(), String> {
    let clock = VirtualClock::default();
    let leases = FakeLeases::default();
    let worker = build(&clock, &leases, reconcile(&clock, Ok(summary(2)), 0))?;
    let mut outcomes = Vec::new();
    worker
        .run(pending::<()>(), |outcome| {
            outcomes.push(outcome);
            if outcomes.len() == 3 {
                worker.stop();
            }
        })
        .await;
    assert_eq!(
        lock(&clock.sweep_starts).clone(),
        vec![0.0, 300_000.0, 600_000.0]
    );
    assert_eq!(outcome_kinds(&outcomes), vec!["swept", "swept", "swept"]);
    assert!(!worker.is_running());
    Ok(())
}

#[tokio::test]
async fn held_lease_skips_the_sweep_without_releasing() -> Result<(), String> {
    let clock = VirtualClock::default();
    let leases = FakeLeases {
        acquire: Some(Ok(false)),
        ..FakeLeases::default()
    };
    let worker = build(&clock, &leases, reconcile(&clock, Ok(summary(0)), 0))?;
    let outcome = worker.tick().await;
    assert_eq!(outcome, TickOutcome::NotAcquired);
    assert!(lock(&clock.sweep_starts).is_empty());
    assert_eq!(
        lock(&leases.calls).clone(),
        vec!["acquire jira:issue-reconcile owner 900000".to_owned()]
    );
    Ok(())
}

#[tokio::test]
async fn lease_error_counts_as_not_acquired() -> Result<(), String> {
    let clock = VirtualClock::default();
    let leases = FakeLeases {
        acquire: Some(Err("redis gone".to_owned())),
        ..FakeLeases::default()
    };
    let worker = build(&clock, &leases, reconcile(&clock, Ok(summary(0)), 0))?;
    assert_eq!(worker.tick().await, TickOutcome::NotAcquired);
    assert!(lock(&clock.sweep_starts).is_empty());
    Ok(())
}

#[tokio::test]
async fn failed_sweep_is_reported_and_the_lease_is_still_released() -> Result<(), String> {
    let clock = VirtualClock::default();
    let leases = FakeLeases::default();
    let worker = build(
        &clock,
        &leases,
        reconcile(&clock, Err("provider 500".to_owned()), 0),
    )?;
    let outcome = worker.tick().await;
    assert_eq!(
        outcome,
        TickOutcome::Failed {
            error: "provider 500".to_owned(),
            renewal_failures: 0,
        }
    );
    assert_eq!(
        lock(&leases.calls).last().cloned(),
        Some("release jira:issue-reconcile owner".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn renewal_failures_are_counted_without_failing_the_sweep() -> Result<(), String> {
    let clock = VirtualClock::default();
    let leases = FakeLeases {
        renew_fails: true,
        ..FakeLeases::default()
    };
    // The sweep yields while in flight so the concurrent renewal timer gets to run.
    let worker = build(&clock, &leases, reconcile(&clock, Ok(summary(1)), 6))?;
    let outcome = worker.tick().await;
    let TickOutcome::Swept {
        summary: swept,
        renewal_failures,
    } = outcome
    else {
        return Err(format!("expected a sweep, got {outcome:?}"));
    };
    assert_eq!(swept, summary(1));
    assert!(
        renewal_failures > 0,
        "renewal must run while the sweep is in flight"
    );
    let calls = lock(&leases.calls).clone();
    let renewals: Vec<&String> = calls
        .iter()
        .filter(|call| call.starts_with("renew "))
        .collect();
    assert_eq!(renewals.len(), renewal_failures);
    assert!(
        renewals
            .iter()
            .all(|call| *call == "renew jira:issue-reconcile owner 900000")
    );
    assert_eq!(
        calls.last().cloned(),
        Some("release jira:issue-reconcile owner".to_owned())
    );
    Ok(())
}

#[tokio::test]
async fn request_run_during_sweep_runs_again_at_the_same_instant() -> Result<(), String> {
    let clock = VirtualClock::default();
    let leases = FakeLeases::default();
    let worker = build(&clock, &leases, reconcile(&clock, Ok(summary(1)), 0))?;
    let mut outcomes = Vec::new();
    worker
        .run(pending::<()>(), |outcome| {
            if outcomes.is_empty() {
                worker.request_run();
            }
            outcomes.push(outcome);
            if outcomes.len() == 2 {
                worker.stop();
            }
        })
        .await;
    assert_eq!(lock(&clock.sweep_starts).clone(), vec![0.0, 0.0]);
    Ok(())
}

#[tokio::test]
async fn stop_during_sweep_drains_it_and_starts_no_more() -> Result<(), String> {
    let clock = VirtualClock::default();
    let leases = FakeLeases::default();
    let worker = build(&clock, &leases, reconcile(&clock, Ok(summary(1)), 0))?;
    let mut outcomes = Vec::new();
    worker
        .run(pending::<()>(), |outcome| {
            outcomes.push(outcome);
            // Called while the sweep is still in flight, as the JavaScript `stop()` awaits it.
            assert!(worker.stop());
        })
        .await;
    assert_eq!(outcome_kinds(&outcomes), vec!["swept"]);
    assert_eq!(lock(&clock.sweep_starts).len(), 1);
    assert!(!worker.is_running());
    Ok(())
}
