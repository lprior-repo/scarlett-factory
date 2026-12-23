use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

#[cfg(test)]
use std::cell::Cell;

use crate::feed::broker::Broker;
use crate::feed::dispatch_wake::{DispatchWakeSubscription, subscribe_dispatch_wakes};
use crate::pg::factory_dispatch_cycle::CycleClaims;
use crate::pg::factory_dispatch_leases::PendingStartRow;
use crate::pg::factory_dispatch_settle::{
    DecisionEffects, DispatchAttempt, Outcome, PgDecisionStore, dispatch_decision,
};
use crate::run_start::pending_start::PendingStart;
use futures_util::future::FutureExt;
use scarlett_core::contracts::factory_dispatch_cycle::{Cycle, Slot};
use scarlett_core::contracts::factory_dispatch_policy::{LEASE_MS, POLL_MS};
use tokio::sync::{Notify, watch};
use tokio::task::{JoinError, JoinSet};
use tokio::time::{Instant, timeout_at};

const SHUTDOWN_DRAIN_BUDGET: Duration = Duration::from_secs(3);

// Counts serve loop iterations on the polling thread so regression tests
// can observe cycle pacing. Test-only: production builds omit it, and each
// test's single-threaded runtime gets its own counter.
#[cfg(test)]
thread_local! {
    pub(super) static SERVE_CYCLES: Cell<usize> = Cell::new(0);
}

mod backpressure;
mod maintenance;
mod retry;
mod wait;
pub use maintenance::MaintenanceHandler;

#[derive(Debug)]
pub(super) enum Renewal {
    Extended(Instant),
    Transient,
    Lost,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ServeReport {
    settled: u64,
    unresolved: usize,
    shutdown_timed_out: bool,
}

struct SlotRelease {
    ledger: SlotsLedger,
    slot: Slot,
    wake: Arc<Notify>,
}

fn spawn_guarded(
    in_flight: &mut JoinSet<bool>,
    ledger: &SlotsLedger,
    slot: Slot,
    wake: &Arc<Notify>,
    task: impl Future<Output = bool> + Send + 'static,
) {
    let slot_release = SlotRelease {
        ledger: ledger.clone(),
        slot,
        wake: wake.clone(),
    };
    in_flight.spawn(async move {
        let _slot = slot_release;
        task.await
    });
}

impl Drop for SlotRelease {
    fn drop(&mut self) {
        self.ledger.release(self.slot);
        self.wake.notify_one();
    }
}

#[derive(Debug)]
enum DrainJoin {
    Settlement(Option<Result<bool, JoinError>>),
    Maintenance(maintenance::JoinedMaintenance),
}

async fn next_drain_join(
    in_flight: &mut JoinSet<bool>,
    maintenance: &mut maintenance::MaintenanceTasks,
) -> Option<DrainJoin> {
    tokio::select! {
        joined = in_flight.join_next(), if !in_flight.is_empty() => {
            Some(DrainJoin::Settlement(joined))
        }
        joined = maintenance.tasks.join_next_with_id(), if !maintenance.is_empty() => {
            Some(DrainJoin::Maintenance(joined))
        }
        else => None,
    }
}

fn record_drain_join(
    joined: DrainJoin,
    maintenance: &mut maintenance::MaintenanceTasks,
    report: &mut ServeReport,
) {
    match joined {
        DrainJoin::Settlement(Some(Ok(true))) => report.settled = report.settled.saturating_add(1),
        DrainJoin::Settlement(Some(Ok(false))) => {}
        DrainJoin::Settlement(Some(Err(error))) => {
            eprintln!("{SETTLE_WARNING}: {error}");
            report.unresolved = report.unresolved.saturating_add(1);
        }
        DrainJoin::Settlement(None) => {}
        DrainJoin::Maintenance(joined) => {
            let outcome = maintenance.reap(joined, SystemClock::now_ms());
            report.unresolved = report.unresolved.saturating_add(outcome.unresolved);
        }
    }
}

fn instant_deadline(now: Instant, delay: Duration) -> Instant {
    now.checked_add(delay).unwrap_or(now)
}

#[cfg(test)]
mod arithmetic_tests {
    use super::instant_deadline;
    use super::{Duration, Instant};

    #[test]
    fn deadline_overflow_is_bounded_to_now() {
        let now = Instant::now();
        assert_eq!(instant_deadline(now, Duration::MAX), now);
    }
}

async fn drain_all_in_flight(
    in_flight: &mut JoinSet<bool>,
    maintenance: &mut maintenance::MaintenanceTasks,
    budget: Duration,
    report: &mut ServeReport,
) {
    let now = Instant::now();
    let deadline = now.checked_add(budget).unwrap_or(now);
    let abort_reap_budget = budget.min(Duration::from_millis(100)).min(budget / 4);
    let drain_deadline = deadline.checked_sub(abort_reap_budget).unwrap_or(now);
    let mut aborting = false;
    while !in_flight.is_empty() || !maintenance.is_empty() {
        let until = if aborting { deadline } else { drain_deadline };
        match timeout_at(until, next_drain_join(in_flight, maintenance)).await {
            Ok(Some(joined)) => record_drain_join(joined, maintenance, report),
            Ok(None) => break,
            Err(_) if !aborting => {
                report.shutdown_timed_out = true;
                in_flight.abort_all();
                maintenance.tasks.abort_all();
                aborting = true;
            }
            Err(_) => {
                report.unresolved = report
                    .unresolved
                    .saturating_add(in_flight.len())
                    .saturating_add(maintenance.tasks.len());
                maintenance.finish_unreaped(SystemClock::now_ms());
                break;
            }
        }
    }
}

use crate::dispatcher::dispatcher::Dispatcher;
use crate::dispatcher::effects::SystemClock;
use crate::dispatcher::pending_store::PgPendingStartStore;
use crate::dispatcher::slots::SlotsLedger;

pub const CYCLE_WARNING: &str = "[Factory] decision dispatch cycle failed";
pub const SETTLE_WARNING: &str = "[Factory] failed to settle a claimed decision";
pub const WAKE_SUBSCRIPTION_WARNING: &str =
    "[Factory] dispatcher wake subscription failed; polling at the poll interval";

/// Subscribe to peer dispatcher wakes. A failed subscription leaves the loop
/// without broker wakes, so the second value carries the warning to print.
fn open_wake_subscription(
    broker: &dyn Broker,
    origin: &str,
) -> (Option<DispatchWakeSubscription>, Option<String>) {
    match subscribe_dispatch_wakes(broker, origin) {
        Ok(subscription) => (Some(subscription), None),
        Err(error) => (None, Some(format!("{WAKE_SUBSCRIPTION_WARNING}: {error}"))),
    }
}

/// Whether the loop may sleep past [`POLL_MS`] on the next-due-work query.
///
/// Any degraded or busy state keeps the poll interval; without a wake
/// subscription peer wakes cannot interrupt a long sleep.
fn may_sleep_past_poll(
    cycle_failed: bool,
    busy: bool,
    supported_claims: bool,
    maintenance_enabled: bool,
    wake_subscribed: bool,
) -> bool {
    !(cycle_failed || busy || supported_claims || maintenance_enabled) && wake_subscribed
}

struct CycleReap {
    maintenance_progress: bool,
    wake_again: bool,
}

/// Reap every finished maintenance task and settlement. Settlements are
/// reaped even when maintenance made progress, so a completed settlement is
/// never left in the join set across the early-continue cycle.
fn reap_finished(
    in_flight: &mut JoinSet<bool>,
    maintenance: &mut maintenance::MaintenanceTasks,
    report: &mut ServeReport,
    dispatcher: &mut Dispatcher,
    now_ms: i64,
) -> CycleReap {
    let mut maintenance_progress = false;
    while let Some(joined) = maintenance.tasks.try_join_next_with_id() {
        let outcome = maintenance.reap(Some(joined), now_ms);
        maintenance_progress |= outcome.progress;
        report.unresolved = report.unresolved.saturating_add(outcome.unresolved);
    }
    let wake_again = backpressure::finish_cycle(in_flight, report, dispatcher);
    CycleReap {
        maintenance_progress,
        wake_again,
    }
}

pub trait PendingHandler: Clone + Send + Sync + 'static {
    fn run(
        &self,
        record: PendingStart,
        owner: &str,
    ) -> impl Future<Output = Result<PendingStartDisposition, crate::run_start::StartError>> + Send;

    fn changed(&self, _project: &str) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingStartDisposition {
    Complete,
    Defer { available_at_ms: i64 },
    Settled,
}

pub struct Serve<'a, DE, H, M> {
    pub dispatcher: &'a mut Dispatcher,
    pub broker: &'a dyn Broker,
    pub origin: &'a str,
    pub wake: Arc<Notify>,
    pub shutdown: &'a mut watch::Receiver<bool>,
    pub decision_effects: &'a DE,
    pub pending_handler: &'a H,
    pub maintenance: M,
}

fn pending_start_from_row(row: PendingStartRow) -> PendingStart {
    PendingStart {
        id: row.id,
        org_id: row.org_id,
        factory_project_id: row.factory_project_id,
        binding_id: row.binding_id,
        message: row.message,
        kickoff_key: row.kickoff_key,
        attempts: i64::from(row.attempts),
    }
}

async fn while_pending<T, F, R>(
    task: impl Future<Output = T>,
    cadence: Duration,
    mut expires: Instant,
    mut renew: F,
) -> Option<T>
where
    F: FnMut() -> R,
    R: Future<Output = Renewal>,
{
    let heartbeat = async {
        loop {
            let next_tick = Instant::now() + cadence;
            let renewed = timeout_at(expires, async {
                tokio::time::sleep_until(next_tick).await;
                renew().await
            })
            .await;
            match renewed {
                Ok(Renewal::Extended(next)) if next > Instant::now() => expires = next,
                // A transient failure must not cancel a healthy handler; retry
                // on the next tick, still bounded by the lease expiry.
                Ok(Renewal::Transient) => continue,
                _ => break,
            }
        }
    };
    tokio::select! {
        biased;
        // Poll the handler first so a completion that lands at the same instant
        // as the expiry boundary is kept instead of being discarded.
        result = task => Some(result),
        _ = heartbeat => None,
    }
}

fn pending_lease_deadline(expires_at_ms: i64) -> Option<Instant> {
    let origin = Instant::now();
    let remaining = u64::try_from(expires_at_ms.checked_sub(SystemClock::now_ms())?).ok()?;
    if remaining == 0 {
        return None;
    }
    origin.checked_add(Duration::from_millis(remaining))
}

/// Pace a wake-driven continuation that produced no claims.
///
/// Sustained external wakes against a full ledger keep yielding empty
/// cycles; without this pace the loop re-runs claim bookkeeping as fast as
/// the runtime allows. A settlement release exits immediately so a freed
/// slot is claimed without waiting for the next poll interval. Returns
/// `false` only when shutdown arrived and the serve loop must stop.
async fn pace_wake_backlog(shutdown: &mut watch::Receiver<bool>, settlement_wake: &Notify) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_millis(POLL_MS as u64)) => true,
        _ = settlement_wake.notified() => true,
        _ = shutdown.changed() => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_settlements<DE, H>(
    in_flight: &mut JoinSet<bool>,
    claims: CycleClaims,
    dispatcher: &Dispatcher,
    ledger: &SlotsLedger,
    wake: &Arc<Notify>,
    decision_effects: &DE,
    pending_handler: &H,
) where
    DE: DecisionEffects + Clone + Send + Sync + 'static,
    H: PendingHandler,
{
    let pool = dispatcher.pool().clone();
    let cycle_now_ms = SystemClock::now_ms();
    for claimed in claims.decisions {
        let slot = claimed.slot;
        let claim_token = claimed.row.lease_owner.clone();
        let handler = pending_handler.clone();
        let effects = decision_effects.clone();
        let ledger_for_task = ledger.clone();
        let pool = pool.clone();
        spawn_guarded(
            in_flight,
            &ledger_for_task,
            slot,
            wake,
            Box::pin(async move {
                let Some(owner_id) = claim_token.as_deref() else {
                    return false;
                };
                let store = PgDecisionStore { pool: &pool };
                let attempt = DispatchAttempt {
                    owner_id,
                    cycle_now_ms,
                    clock: &SystemClock,
                    lease_ms: LEASE_MS,
                };

                match dispatch_decision(&store, &effects, &claimed.row, attempt).await {
                    Ok(Outcome::Completed | Outcome::Proposed | Outcome::Settled(_)) => {
                        handler.changed(&claimed.row.factory_project_id);
                        true
                    }
                    Err(_) => {
                        eprintln!("{SETTLE_WARNING} {}", claimed.row.id);
                        false
                    }
                }
            }),
        );
    }
    for row in claims.pending_starts {
        let Some(lease_owner) = row.lease_owner.clone() else {
            ledger.release(Slot::Run);
            wake.notify_one();
            continue;
        };
        let expires = row.lease_expires_at_ms.and_then(pending_lease_deadline);
        if row.message.is_some() && expires.is_none() {
            ledger.release(Slot::Run);
            wake.notify_one();
            continue;
        }
        let record = pending_start_from_row(row);
        let handler = pending_handler.clone();
        let ledger = ledger.clone();
        let wake = wake.clone();
        let pool = pool.clone();
        let pending_store = PgPendingStartStore {
            pool: pool.clone(),
            owner_id: lease_owner.clone(),
        };
        spawn_guarded(
            in_flight,
            &ledger,
            Slot::Run,
            &wake,
            Box::pin(async move {
                if record.message.is_none() {
                    let completed = match pending_store.complete_claim(&record).await {
                        Ok(completed) => completed,
                        Err(error) => {
                            eprintln!(
                                "{SETTLE_WARNING}: pending completion {}: {error}",
                                record.id
                            );
                            false
                        }
                    };
                    if completed {
                        handler.changed(&record.factory_project_id);
                    }
                    return completed;
                }
                let Some(expires) = expires else {
                    return false;
                };
                let outcome = while_pending(
                    Box::pin(handler.run(record.clone(), &lease_owner)),
                    Duration::from_millis((LEASE_MS / 3) as u64),
                    expires,
                    || {
                        Box::pin(async {
                            let Some(until_ms) = SystemClock::now_ms().checked_add(LEASE_MS) else {
                                return Renewal::Lost;
                            };
                            let deadline = pending_lease_deadline(until_ms);
                            match pending_store.renew(&record, until_ms).await {
                                Ok(true) => match deadline {
                                    Some(deadline) => Renewal::Extended(deadline),
                                    None => Renewal::Lost,
                                },
                                Ok(false) => Renewal::Lost,
                                Err(error) => {
                                    eprintln!("{SETTLE_WARNING}: pending renewal: {error}");
                                    Renewal::Transient
                                }
                            }
                        })
                    },
                )
                .await;

                match outcome {
                    Some(Ok(PendingStartDisposition::Settled)) => {
                        handler.changed(&record.factory_project_id);
                        true
                    }
                    Some(Ok(PendingStartDisposition::Complete)) => {
                        match pending_store.complete_claim(&record).await {
                            Ok(true) => {
                                handler.changed(&record.factory_project_id);
                                true
                            }
                            Ok(false) => false,
                            Err(error) => {
                                eprintln!(
                                    "{SETTLE_WARNING}: pending completion {}: {error}",
                                    record.id
                                );
                                false
                            }
                        }
                    }
                    Some(Ok(PendingStartDisposition::Defer { available_at_ms })) => {
                        match pending_store.defer(&record, available_at_ms).await {
                            Ok(true) => {
                                handler.changed(&record.factory_project_id);
                                true
                            }
                            Ok(false) => false,
                            Err(error) => {
                                eprintln!(
                                    "{SETTLE_WARNING}: pending deferral {}: {error}",
                                    record.id
                                );
                                false
                            }
                        }
                    }
                    Some(Err(error)) => match pending_store
                        .settle_failure(&record, &error, SystemClock::now_ms())
                        .await
                    {
                        Ok(true) => {
                            handler.changed(&record.factory_project_id);
                            true
                        }
                        Ok(false) => false,
                        Err(error) => {
                            eprintln!("{SETTLE_WARNING}: pending failure {}: {error:?}", record.id);
                            false
                        }
                    },
                    None => false,
                }
            }),
        );
    }
}

pub async fn serve<DE, H, M>(ctx: Serve<'_, DE, H, M>) -> u64
where
    DE: DecisionEffects + Clone + Send + Sync + 'static,
    H: PendingHandler,
    M: MaintenanceHandler,
{
    serve_with_drain_budget(ctx, SHUTDOWN_DRAIN_BUDGET)
        .await
        .settled
}

async fn serve_with_drain_budget<DE, H, M>(
    ctx: Serve<'_, DE, H, M>,
    drain_budget: Duration,
) -> ServeReport
where
    DE: DecisionEffects + Clone + Send + Sync + 'static,
    H: PendingHandler,
    M: MaintenanceHandler,
{
    let Serve {
        dispatcher,
        broker,
        origin,
        wake,
        shutdown,
        decision_effects,
        pending_handler,
        maintenance: maintenance_handler,
    } = ctx;
    let mut report = ServeReport::default();
    let (mut wakes, subscription_warning) = open_wake_subscription(broker, origin);
    if let Some(warning) = subscription_warning {
        eprintln!("{warning}");
    }
    let ledger = dispatcher.ledger().clone();
    dispatcher.start();
    let mut in_flight: JoinSet<bool> = JoinSet::new();
    let settlement_wake = Arc::new(Notify::new());
    let mut maintenance = maintenance::MaintenanceTasks::new();
    loop {
        #[cfg(test)]
        SERVE_CYCLES.with(|cycles| cycles.set(cycles.get().saturating_add(1)));
        if *shutdown.borrow() {
            break;
        }
        maintenance.spawn_due(&maintenance_handler, SystemClock::now_ms());
        dispatcher.finish_cycle();
        let now_ms = SystemClock::now_ms();
        let cycle = tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            result = dispatcher.run_cycle(now_ms) => result,
        };
        let (cycle_busy, cycle_failed, cycle_produced) = match cycle {
            Ok(claims) => {
                let cycle_busy = claims.busy;
                let cycle_produced =
                    !claims.decisions.is_empty() || !claims.pending_starts.is_empty();
                spawn_settlements(
                    &mut in_flight,
                    claims,
                    dispatcher,
                    &ledger,
                    &settlement_wake,
                    decision_effects,
                    pending_handler,
                );
                (cycle_busy, false, cycle_produced)
            }
            Err(error) => {
                eprintln!("{CYCLE_WARNING} {error}");
                (false, true, false)
            }
        };
        let external_wake = (wakes
            .as_mut()
            .map_or(0, |subscription| subscription.drain_wakes())
            > 0)
            || wake.notified().now_or_never().is_some();
        // A busy ready queue may take several bounded claim cycles to fill all
        // configured credits. Let active handlers run between batches so their
        // completion and lease-renewal futures are not starved by intake.
        if cycle_produced && !in_flight.is_empty() {
            tokio::task::yield_now().await;
        }
        if external_wake {
            dispatcher.wake();
            maintenance.wake();
        }
        let CycleReap {
            maintenance_progress,
            wake_again,
        } = reap_finished(
            &mut in_flight,
            &mut maintenance,
            &mut report,
            dispatcher,
            SystemClock::now_ms(),
        );
        if maintenance_progress {
            dispatcher.wake();
            continue;
        }
        let busy = cycle_busy || Cycle::new(ledger.snapshot()).busy();
        let work_pressure = busy || !in_flight.is_empty();
        if external_wake && work_pressure {
            // An empty cycle under sustained external wakes must not spin:
            // pace at POLL_MS so claim bookkeeping cannot run unbounded,
            // while a settlement release or shutdown exits the pace at once.
            if !cycle_produced && !pace_wake_backlog(&mut *shutdown, &settlement_wake).await {
                break;
            }
            continue;
        }
        if wake_again && !cycle_failed && work_pressure {
            if !cycle_produced && !pace_wake_backlog(&mut *shutdown, &settlement_wake).await {
                break;
            }
            continue;
        }
        if wake_again || external_wake {
            // Pace sustained wake bursts so claim and delay SQL run at most
            // every POLL_MS while no work is in flight.
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(POLL_MS as u64)) => continue,
                _ = shutdown.changed() => break,
            }
        }
        if *shutdown.borrow() {
            break;
        }
        let idle_delay = if may_sleep_past_poll(
            cycle_failed,
            busy,
            dispatcher.supported_claims_enabled(),
            maintenance.any_enabled(&maintenance_handler),
            wakes.is_some(),
        ) {
            Some(tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                result = dispatcher.next_delay_ms(now_ms, false, None) => result,
            })
        } else {
            None
        };
        let (delay_ms, delay_error) = retry::schedule_delay_ms(idle_delay);
        if let Some(error) = delay_error {
            eprintln!("{CYCLE_WARNING}: next dispatcher retry delay failed: {error}");
        }
        // A held dispatcher must notice the pause file's removal within one poll.
        let delay_ms = if dispatcher.paused() {
            delay_ms.min(POLL_MS)
        } else {
            delay_ms
        };
        let idle_ms = u64::try_from(delay_ms.max(0)).unwrap_or(0);
        let idle_deadline = instant_deadline(Instant::now(), Duration::from_millis(idle_ms));
        match wait::wait_for_idle_wake(
            idle_deadline,
            shutdown,
            &wake,
            &settlement_wake,
            &mut maintenance,
            &mut || {
                wakes
                    .as_mut()
                    .map_or(0, |subscription| subscription.drain_wakes())
            },
        )
        .await
        {
            wait::IdleWake::Deadline | wait::IdleWake::Settlement => {
                dispatcher.wake();
            }
            wait::IdleWake::Broker | wait::IdleWake::Local => {
                dispatcher.wake();
                maintenance.wake();
            }
            wait::IdleWake::Maintenance(joined) => {
                let outcome = maintenance.reap(joined, SystemClock::now_ms());
                report.unresolved = report.unresolved.saturating_add(outcome.unresolved);
                if outcome.progress {
                    dispatcher.wake();
                }
            }
            wait::IdleWake::Shutdown => break,
        }
    }
    dispatcher.stop();
    drain_all_in_flight(&mut in_flight, &mut maintenance, drain_budget, &mut report).await;
    if report.shutdown_timed_out {
        eprintln!(
            "Dispatcher shutdown timed out; {} tasks did not join successfully",
            report.unresolved
        );
    }
    report
}

#[cfg(test)]
mod tests;
