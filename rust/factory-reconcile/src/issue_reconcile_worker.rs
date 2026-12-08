//! Port of `@mastra/factory` `dist/integrations/issue-reconcile-worker.js`: a timer loop that runs
//! one integration's reconcile sweep, gated by a lease so only one process sweeps at a time.
//!
//! [`LoopState`] is the timer state machine: start schedules an immediate sweep, a finished sweep
//! schedules the next one after the interval (or immediately when a run was requested during it),
//! and a stop cancels the pending timer while the sweep in flight is allowed to finish. It takes
//! the current time as an argument and does no I/O.
//!
//! [`IssueReconcileWorker::tick`] is one lease-gated sweep. It acquires the lease (a lease error
//! counts as not acquired), renews it on a timer while the sweep runs, and releases it afterwards.
//! [`IssueReconcileWorker::run`] joins the two with a [`Clock`] and a stop signal.
//!
//! Lease provider, reconcile, and clock sit behind traits. The JavaScript unwraps the lease
//! provider from the pubsub (`getLeaseProvider`, then `isLeaseProvider`, then `lease`); that wiring
//! is the caller's job here. The owner id is injected rather than generated, so tests are
//! deterministic. Log lines are not emitted; the outcome of each tick is returned instead.

use std::convert::Infallible;
use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use futures_util::future::{Either, select};

use crate::issue_reconciler::ReconcileSummary;

/// The sweep interval when the caller does not set one.
pub const DEFAULT_ISSUE_RECONCILE_INTERVAL_MS: f64 = 300_000.0;
/// The shortest lease the worker asks for.
pub const MIN_LEASE_TTL_MS: f64 = 30_000.0;
/// The shortest gap between lease renewals.
pub const MIN_RENEWAL_INTERVAL_MS: f64 = 1_000.0;

/// The distributed lease the sweep runs under.
#[async_trait]
pub trait LeaseProvider: Send + Sync {
    /// Whether `owner` now holds `key`. An error is treated by the worker as not acquired.
    async fn acquire_lease(&self, key: &str, owner: &str, ttl_ms: f64) -> Result<bool, String>;
    async fn renew_lease(&self, key: &str, owner: &str, ttl_ms: f64) -> Result<bool, String>;
    async fn release_lease(&self, key: &str, owner: &str) -> Result<(), String>;
}

/// The reconcile sweep one tick runs.
#[async_trait]
pub trait Reconcile: Send + Sync {
    async fn reconcile(&self) -> Result<ReconcileSummary, String>;
}

/// Wall-clock millis, and a sleep that a test can replace with virtual time.
#[async_trait]
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> f64;
    async fn sleep(&self, ms: f64);
}

/// What one tick did.
#[derive(Debug, Clone, PartialEq)]
pub enum TickOutcome {
    /// Another owner holds the lease, or the lease call failed. No sweep ran.
    NotAcquired,
    /// The sweep returned. `renewal_failures` counts renewals that errored during it.
    Swept {
        summary: ReconcileSummary,
        renewal_failures: usize,
    },
    /// The sweep itself failed. `renewal_failures` counts renewals that errored during it.
    Failed {
        error: String,
        renewal_failures: usize,
    },
}

/// The timer state, with no clock or I/O of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopState {
    interval_ms: f64,
    running: bool,
    rerun: bool,
    due_at: Option<f64>,
    in_flight: bool,
}

impl LoopState {
    pub fn new(interval_ms: f64) -> Self {
        Self {
            interval_ms,
            running: false,
            rerun: false,
            due_at: None,
            in_flight: false,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    /// When the next sweep is due. `None` while stopped or when nothing is scheduled.
    pub fn next_due(&self) -> Option<f64> {
        self.due_at.filter(|_| self.running)
    }

    /// Starts the loop. The first sweep is due now. A second start while running does nothing.
    pub fn start(&mut self, now: f64) {
        if self.running {
            return;
        }
        self.running = true;
        self.schedule(now, 0.0);
    }

    /// Stops the loop and cancels the pending timer. A sweep already in flight is not cancelled;
    /// the caller waits for it to finish. Returns whether one is in flight.
    pub fn stop(&mut self) -> bool {
        self.running = false;
        self.due_at = None;
        self.in_flight
    }

    /// Asks for a sweep now. While one is in flight, one more runs right after it.
    pub fn request_run(&mut self, now: f64) {
        if !self.running {
            return;
        }
        if self.in_flight {
            self.rerun = true;
            return;
        }
        self.schedule(now, 0.0);
    }

    /// Claims the due sweep if its time has come. Returns `false` when it is not due or not running.
    pub fn begin_tick(&mut self, now: f64) -> bool {
        match self.next_due() {
            Some(due) if due <= now && !self.in_flight => {
                self.due_at = None;
                self.in_flight = true;
                true
            }
            _ => false,
        }
    }

    /// Marks the sweep finished and schedules the next one: immediately if a run was requested
    /// during it, otherwise after the interval. Nothing is scheduled once stopped.
    pub fn finish_tick(&mut self, now: f64) {
        self.in_flight = false;
        let rerun = std::mem::take(&mut self.rerun);
        self.schedule(now, if rerun { 0.0 } else { self.interval_ms });
    }

    fn schedule(&mut self, now: f64, delay: f64) {
        if self.running {
            self.due_at = Some(now + delay);
        }
    }
}

/// One integration's reconcile worker.
pub struct IssueReconcileWorker<L, R, C> {
    integration_id: String,
    lease_key: String,
    owner: String,
    lease_ttl_ms: f64,
    leases: L,
    reconcile: R,
    clock: C,
    state: Mutex<LoopState>,
}

impl<L: LeaseProvider, R: Reconcile, C: Clock> IssueReconcileWorker<L, R, C> {
    /// `interval_ms` defaults to [`DEFAULT_ISSUE_RECONCILE_INTERVAL_MS`]. It must be finite and
    /// positive. The lease lasts at least [`MIN_LEASE_TTL_MS`] and at least three intervals.
    pub fn new(
        integration_id: &str,
        interval_ms: Option<f64>,
        owner: &str,
        leases: L,
        reconcile: R,
        clock: C,
    ) -> Result<Self, String> {
        let interval_ms = interval_ms.unwrap_or(DEFAULT_ISSUE_RECONCILE_INTERVAL_MS);
        if !interval_ms.is_finite() || interval_ms <= 0.0 {
            return Err(format!(
                "{integration_id} issue reconcile interval must be a positive number."
            ));
        }
        Ok(Self {
            integration_id: integration_id.to_owned(),
            lease_key: format!("{integration_id}:issue-reconcile"),
            owner: owner.to_owned(),
            lease_ttl_ms: MIN_LEASE_TTL_MS.max(interval_ms * 3.0),
            leases,
            reconcile,
            clock,
            state: Mutex::new(LoopState::new(interval_ms)),
        })
    }

    /// The name the worker registers under.
    pub fn name(&self) -> String {
        format!("{}-issue-reconcile", self.integration_id)
    }

    pub fn lease_key(&self) -> &str {
        &self.lease_key
    }

    pub fn lease_ttl_ms(&self) -> f64 {
        self.lease_ttl_ms
    }

    pub fn is_running(&self) -> bool {
        self.state().is_running()
    }

    pub fn start(&self) {
        let now = self.clock.now_ms();
        self.state().start(now);
    }

    /// Stops the loop. Returns whether a sweep is in flight that the caller should wait for.
    pub fn stop(&self) -> bool {
        self.state().stop()
    }

    pub fn request_run(&self) {
        let now = self.clock.now_ms();
        self.state().request_run(now);
    }

    /// Runs the loop until `stop` resolves. Each due sweep runs to completion before the stop
    /// is honoured, so stopping drains the sweep in flight. `on_tick` receives each outcome.
    pub async fn run<S, F>(&self, stop: S, mut on_tick: F)
    where
        S: Future<Output = ()> + Unpin + Send,
        F: FnMut(TickOutcome) + Send,
    {
        let mut stop = stop;
        self.start();
        loop {
            let Some(due) = self.state().next_due() else {
                break;
            };
            let delay = (due - self.clock.now_ms()).max(0.0);
            if let Either::Right(_) = select(self.clock.sleep(delay), &mut stop).await {
                self.stop();
                break;
            }
            let claimed = {
                let now = self.clock.now_ms();
                self.state().begin_tick(now)
            };
            if !claimed {
                continue;
            }
            let outcome = self.tick().await;
            on_tick(outcome);
            let now = self.clock.now_ms();
            self.state().finish_tick(now);
        }
    }

    /// One lease-gated sweep. The lease is released whatever the sweep returns.
    pub async fn tick(&self) -> TickOutcome {
        let acquired = matches!(
            self.leases
                .acquire_lease(&self.lease_key, &self.owner, self.lease_ttl_ms)
                .await,
            Ok(true)
        );
        if !acquired {
            return TickOutcome::NotAcquired;
        }
        let renewals = Mutex::new(0usize);
        let sweep = self.reconcile.reconcile();
        let renew = self.renew_leases(&renewals);
        futures_util::pin_mut!(sweep, renew);
        let result = match select(sweep, renew).await {
            Either::Left((result, _)) => result,
            Either::Right((never, _)) => match never {},
        };
        let renewal_failures = *renewals.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self
            .leases
            .release_lease(&self.lease_key, &self.owner)
            .await;
        match result {
            Ok(summary) => TickOutcome::Swept {
                summary,
                renewal_failures,
            },
            Err(error) => TickOutcome::Failed {
                error,
                renewal_failures,
            },
        }
    }

    /// Renews the lease every `max(1s, ttl / 3)` until the caller drops this future. A failed
    /// renewal is counted and the loop goes on, as the JavaScript logs it and keeps the timer.
    async fn renew_leases(&self, failures: &Mutex<usize>) -> Infallible {
        let every = MIN_RENEWAL_INTERVAL_MS.max((self.lease_ttl_ms / 3.0).floor());
        loop {
            self.clock.sleep(every).await;
            if self
                .leases
                .renew_lease(&self.lease_key, &self.owner, self.lease_ttl_ms)
                .await
                .is_err()
            {
                *failures.lock().unwrap_or_else(PoisonError::into_inner) += 1;
            }
        }
    }

    fn state(&self) -> MutexGuard<'_, LoopState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
