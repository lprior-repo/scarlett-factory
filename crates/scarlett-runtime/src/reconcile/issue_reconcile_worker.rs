use std::future::Future;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use tokio::sync::Notify;
use futures_util::future::{Either, select};

use crate::reconcile::issue_reconciler::ReconcileSummary;

pub const DEFAULT_ISSUE_RECONCILE_INTERVAL_MS: f64 = 300_000.0;
pub const MIN_LEASE_TTL_MS: f64 = 30_000.0;
pub const MIN_RENEWAL_INTERVAL_MS: f64 = 1_000.0;

#[async_trait]
pub trait LeaseProvider: Send + Sync {
    async fn acquire_lease(&self, key: &str, owner: &str, ttl_ms: f64) -> Result<bool, String>;
    async fn renew_lease(&self, key: &str, owner: &str, ttl_ms: f64) -> Result<bool, String>;
    async fn release_lease(&self, key: &str, owner: &str) -> Result<(), String>;
}

#[async_trait]
pub trait Reconcile: Send + Sync {
    async fn reconcile(&self) -> Result<ReconcileSummary, String>;
}

#[async_trait]
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> f64;
    async fn sleep(&self, ms: f64);
}

#[derive(Debug, Clone, PartialEq)]
pub enum TickOutcome {
    NotAcquired,
    Swept {
        summary: ReconcileSummary,
        renewal_failures: usize,
    },
    Failed {
        error: String,
        renewal_failures: usize,
    },
}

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

    pub fn next_due(&self) -> Option<f64> {
        self.due_at.filter(|_| self.running)
    }

    pub fn start(&mut self, now: f64) {
        if self.running {
            return;
        }
        self.running = true;
        self.schedule(now, 0.0);
    }

    pub fn stop(&mut self) -> bool {
        self.running = false;
        self.due_at = None;
        self.in_flight
    }

    pub fn request_run(&mut self, now: f64) {
        self.request_run_and_wake(now);
    }

    fn request_run_and_wake(&mut self, now: f64) -> bool {
        if !self.running {
            return false;
        }
        if self.in_flight {
            self.rerun = true;
            return false;
        }
        self.schedule(now, 0.0);
        true
    }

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

    pub fn finish_tick(&mut self, now: f64) {
        self.in_flight = false;
        let rerun = std::mem::take(&mut self.rerun);
        self.schedule(now, if rerun { 0.0 } else { self.interval_ms });
    }

    fn schedule(&mut self, now: f64, delay: f64) {
        if self.running {
            let due = now + delay;
            self.due_at = Some(if due.is_finite() { due } else { f64::MAX });
        }
    }
}

pub struct IssueReconcileWorker<L, R, C> {
    integration_id: String,
    lease_key: String,
    owner: String,
    lease_ttl_ms: f64,
    leases: L,
    reconcile: R,
    clock: C,
    state: Mutex<LoopState>,
    wake: Notify,
}

impl<L: LeaseProvider, R: Reconcile, C: Clock> IssueReconcileWorker<L, R, C> {
    pub fn new(
        integration_id: &str,
        interval_ms: Option<f64>,
        owner: &str,
        leases: L,
        reconcile: R,
        clock: C,
    ) -> Result<Self, String> {
        let interval_ms = interval_ms.unwrap_or(DEFAULT_ISSUE_RECONCILE_INTERVAL_MS);
        if !interval_ms.is_finite() || interval_ms <= 0.0 || interval_ms > f64::MAX / 3.0 {
            return Err(format!(
                "{integration_id} issue reconcile interval must be a positive number."
            ));
        }
        let lease_ttl_ms = MIN_LEASE_TTL_MS.max(interval_ms * 3.0);
        if !lease_ttl_ms.is_finite() {
            return Err(format!(
                "{integration_id} issue reconcile interval must be a positive number."
            ));
        }
        Ok(Self {
            integration_id: integration_id.to_owned(),
            lease_key: format!("{integration_id}:issue-reconcile"),
            owner: owner.to_owned(),
            lease_ttl_ms,
            leases,
            reconcile,
            clock,
            state: Mutex::new(LoopState::new(interval_ms)),
            wake: Notify::new(),
        })
    }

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

    pub fn stop(&self) -> bool {
        let in_flight = self.state().stop();
        self.wake.notify_one();
        in_flight
    }

    pub fn request_run(&self) {
        let now = self.clock.now_ms();
        if self.state().request_run_and_wake(now) {
            self.wake.notify_one();
        }
    }

    pub async fn run<S, F>(&self, stop: S, mut on_tick: F)
    where
        S: Future<Output = ()> + Unpin + Send,
        F: FnMut(TickOutcome) + Send,
    {
        let mut stop = stop;
        self.start();
        loop {
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let Some(due) = self.state().next_due() else {
                break;
            };
            let remaining = due - self.clock.now_ms();
            let delay = if remaining.is_finite() {
                remaining.max(0.0)
            } else {
                f64::MAX
            };
            tokio::select! {
                _ = &mut stop => {
                    self.stop();
                    break;
                }
                _ = self.clock.sleep(delay) => {}
                _ = &mut notified => continue,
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
            Either::Right((error, _)) => Err(error),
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

    async fn renew_leases(&self, failures: &Mutex<usize>) -> String {
        let every = MIN_RENEWAL_INTERVAL_MS.max((self.lease_ttl_ms / 3.0).floor());
        loop {
            self.clock.sleep(every).await;
            match self
                .leases
                .renew_lease(&self.lease_key, &self.owner, self.lease_ttl_ms)
                .await
            {
                Ok(true) => {}
                Ok(false) => {
                    *failures.lock().unwrap_or_else(PoisonError::into_inner) += 1;
                    return "lease renewal was rejected; sweep cancelled".to_owned();
                }
                Err(error) => {
                    *failures.lock().unwrap_or_else(PoisonError::into_inner) += 1;
                    return format!("lease renewal failed; sweep cancelled: {error}");
                }
            }
        }
    }

    fn state(&self) -> MutexGuard<'_, LoopState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
