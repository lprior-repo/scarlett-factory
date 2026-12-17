use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use factory_feed::broker::Broker;
use factory_feed::dispatch_wake::subscribe_dispatch_wakes;
use factory_run_start::pending_start::PendingStart;
use futures_util::future::FutureExt;
use mastra_contracts::factory_dispatch_cycle::Slot;
use mastra_contracts::factory_dispatch_policy::SlotsInUse;
use mastra_contracts::factory_dispatch_policy::{IDLE_RECHECK_MS, LEASE_MS, POLL_MS};
use mastra_pg::factory_dispatch_cycle::CycleClaims;
use mastra_pg::factory_dispatch_leases::PendingStartRow;
use mastra_pg::factory_dispatch_settle::{
    DecisionEffects, DispatchAttempt, Outcome, PgDecisionStore, dispatch_decision,
};
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, timeout_at};

const SHUTDOWN_DRAIN_BUDGET: Duration = Duration::from_secs(3);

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

async fn reap_aborted(in_flight: &mut JoinSet<bool>, report: &mut ServeReport) {
    while let Some(joined) = in_flight.join_next().await {
        match joined {
            Ok(true) => report.settled += 1,
            Ok(false) => {}
            Err(error) if error.is_cancelled() => report.unresolved += 1,
            Err(error) => {
                eprintln!("{SETTLE_WARNING}: {error}");
                report.unresolved += 1;
            }
        }
    }
}

async fn drain_in_flight(
    in_flight: &mut JoinSet<bool>,
    budget: Duration,
    report: &mut ServeReport,
) {
    let deadline = Instant::now() + budget;
    while !in_flight.is_empty() {
        match timeout_at(deadline, in_flight.join_next()).await {
            Ok(Some(Ok(true))) => report.settled += 1,
            Ok(Some(Ok(false))) => {}
            Ok(Some(Err(error))) => {
                eprintln!("{SETTLE_WARNING}: {error}");
                report.unresolved += 1;
            }
            Ok(None) => break,
            Err(_) => {
                report.shutdown_timed_out = true;
                in_flight.abort_all();
                if tokio::time::timeout(Duration::from_secs(1), reap_aborted(in_flight, report))
                    .await
                    .is_err()
                {
                    report.unresolved += in_flight.len();
                }
                break;
            }
        }
    }
}

use crate::dispatcher::Dispatcher;
use crate::effects::{Settled, SystemClock};
use crate::pending_store::PgPendingStartStore;
use crate::slots::SlotsLedger;

pub const CYCLE_WARNING: &str = "[Factory] decision dispatch cycle failed";
pub const SETTLE_WARNING: &str = "[Factory] failed to settle a claimed decision";

pub trait PendingHandler: Clone + Send + Sync + 'static {
    fn run(
        &self,
        record: PendingStart,
        owner: &str,
    ) -> impl Future<Output = Result<PendingStartDisposition, factory_run_start::StartError>> + Send;

    fn changed(&self, _project: &str) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingStartDisposition {
    Complete,
    Defer { available_at_ms: i64 },
    Settled,
}

pub struct Serve<'a, DE, H> {
    pub dispatcher: &'a mut Dispatcher,
    pub broker: &'a dyn Broker,
    pub origin: &'a str,
    pub wake: Arc<Notify>,
    pub shutdown: &'a mut watch::Receiver<bool>,
    pub decision_effects: &'a DE,
    pub pending_handler: &'a H,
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

fn in_flight_busy(slots: SlotsInUse) -> bool {
    slots.run > 0 || slots.interactive > 0 || slots.bookkeeping > 0
}

async fn while_pending<T, F, R>(
    task: impl Future<Output = T>,
    cadence: Duration,
    mut expires: Instant,
    mut renew: F,
) -> Option<T>
where
    F: FnMut() -> R,
    R: Future<Output = Option<Instant>>,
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
                Ok(Some(next)) if next > Instant::now() => expires = next,
                _ => break,
            }
        }
    };
    tokio::select! {
        biased;
        _ = heartbeat => None,
        result = task => Some(result),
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
        let handler = pending_handler.clone();
        let effects = decision_effects.clone();
        let ledger_for_task = ledger.clone();
        let pool = pool.clone();
        spawn_guarded(in_flight, &ledger_for_task, slot, wake, async move {
            let Some(owner_id) = claimed.row.lease_owner.as_deref() else {
                return false;
            };
            let store = PgDecisionStore { pool: &pool };
            let attempt = DispatchAttempt {
                owner_id,
                cycle_now_ms,
                clock: &SystemClock,
                lease_ms: LEASE_MS,
            };
            let worked = match dispatch_decision(&store, &effects, &claimed.row, attempt).await {
                Ok(Outcome::Settled(Settled::Failed(failure))) => {
                    eprintln!(
                        "Native decision {} settled {}",
                        claimed.row.id,
                        if failure.terminal {
                            "terminal"
                        } else {
                            "retry"
                        }
                    );
                    handler.changed(&claimed.row.factory_project_id);
                    true
                }
                Ok(Outcome::Settled(Settled::Postponed { .. })) => {
                    eprintln!("Native decision {} deferred", claimed.row.id);
                    handler.changed(&claimed.row.factory_project_id);
                    true
                }
                Ok(
                    Outcome::Completed | Outcome::Proposed | Outcome::Settled(Settled::Superseded),
                ) => {
                    handler.changed(&claimed.row.factory_project_id);
                    true
                }
                Err(error) => {
                    eprintln!("{SETTLE_WARNING} {}: {error:?}", claimed.row.id);
                    false
                }
            };
            worked
        });
    }
    for row in claims.pending_starts {
        let Some(owner_id) = row.lease_owner.clone() else {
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
            owner_id,
        };
        spawn_guarded(in_flight, &ledger, Slot::Run, &wake, async move {
            if record.message.is_none() {
                let completed = pending_store.complete_claim(&record).await.unwrap_or(false);
                if completed {
                    handler.changed(&record.factory_project_id);
                }
                return completed;
            }
            let Some(expires) = expires else {
                return false;
            };
            let outcome = while_pending(
                handler.run(record.clone(), &pending_store.owner_id),
                Duration::from_millis((LEASE_MS / 3) as u64),
                expires,
                || async {
                    let until_ms = SystemClock::now_ms().checked_add(LEASE_MS)?;
                    let deadline = pending_lease_deadline(until_ms)?;
                    match pending_store.renew(&record, until_ms).await {
                        Ok(true) => Some(deadline),
                        Ok(false) => None,
                        Err(error) => {
                            eprintln!("{SETTLE_WARNING}: pending renewal: {error}");
                            None
                        }
                    }
                },
            )
            .await;
            let worked = match outcome {
                Some(Ok(PendingStartDisposition::Settled)) => {
                    handler.changed(&record.factory_project_id);
                    true
                }
                Some(Ok(PendingStartDisposition::Complete)) => {
                    if pending_store.complete_claim(&record).await.unwrap_or(false) {
                        handler.changed(&record.factory_project_id);
                        true
                    } else {
                        false
                    }
                }
                Some(Ok(PendingStartDisposition::Defer { available_at_ms })) => {
                    if pending_store
                        .defer(&record, available_at_ms)
                        .await
                        .unwrap_or(false)
                    {
                        handler.changed(&record.factory_project_id);
                        true
                    } else {
                        false
                    }
                }
                Some(Err(error)) => match pending_store
                    .settle_failure(&record, &error, SystemClock::now_ms())
                    .await
                {
                    Ok(true) => {
                        let terminal = match &error {
                            factory_run_start::StartError::Failed { code, .. } => {
                                mastra_contracts::factory_dispatch_errors::is_terminal_failure(
                                    record.attempts,
                                    *code,
                                )
                            }
                            factory_run_start::StartError::Unknown(_) => {
                                mastra_contracts::factory_dispatch_errors::is_terminal_failure(
                                    record.attempts,
                                    mastra_contracts::factory_dispatch_errors::FailureCode::Unknown,
                                )
                            }
                            factory_run_start::StartError::Stopped => false,
                        };
                        eprintln!(
                            "Native pending start {} settled {}",
                            record.id,
                            if terminal { "terminal" } else { "retry" }
                        );
                        handler.changed(&record.factory_project_id);
                        true
                    }
                    _ => false,
                },
                None => false,
            };
            worked
        });
    }
}

pub async fn serve<DE, H>(ctx: Serve<'_, DE, H>) -> u64
where
    DE: DecisionEffects + Clone + Send + Sync + 'static,
    H: PendingHandler,
{
    serve_with_drain_budget(ctx, SHUTDOWN_DRAIN_BUDGET)
        .await
        .settled
}

async fn serve_with_drain_budget<DE, H>(
    ctx: Serve<'_, DE, H>,
    drain_budget: Duration,
) -> ServeReport
where
    DE: DecisionEffects + Clone + Send + Sync + 'static,
    H: PendingHandler,
{
    let Serve {
        dispatcher,
        broker,
        origin,
        wake,
        shutdown,
        decision_effects,
        pending_handler,
    } = ctx;
    let mut report = ServeReport::default();
    let mut wakes = subscribe_dispatch_wakes(broker, origin);
    let ledger = dispatcher.ledger().clone();
    dispatcher.start();
    let mut in_flight: JoinSet<bool> = JoinSet::new();
    loop {
        if *shutdown.borrow() {
            break;
        }
        dispatcher.finish_cycle();
        let now_ms = SystemClock::now_ms();
        let cycle = tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            result = dispatcher.run_cycle(now_ms) => result,
        };
        let cycle_busy = match cycle {
            Ok(claims) => {
                let cycle_busy = claims.busy;
                spawn_settlements(
                    &mut in_flight,
                    claims,
                    dispatcher,
                    &ledger,
                    &wake,
                    decision_effects,
                    pending_handler,
                );
                cycle_busy
            }
            Err(error) => {
                eprintln!("{CYCLE_WARNING} {error}");
                false
            }
        };
        let external_wake = (wakes
            .as_mut()
            .map_or(0, |subscription| subscription.drain_wakes())
            > 0)
            || wake.notified().now_or_never().is_some();
        if external_wake {
            dispatcher.wake();
        }
        if dispatcher.finish_cycle() {
            continue;
        }
        while let Some(joined) = in_flight.try_join_next() {
            match joined {
                Ok(true) => report.settled += 1,
                Ok(false) => {}
                Err(error) => {
                    eprintln!("{SETTLE_WARNING}: {error}");
                    report.unresolved += 1;
                }
            }
        }
        if *shutdown.borrow() {
            break;
        }
        let busy = cycle_busy || in_flight_busy(ledger.snapshot());
        let delay_ms = if busy || dispatcher.supported_claims_enabled() {
            POLL_MS
        } else {
            let delay = tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                result = dispatcher.next_delay_ms(now_ms, false, None) => result,
            };
            delay
                .unwrap_or(IDLE_RECHECK_MS)
                .clamp(POLL_MS, IDLE_RECHECK_MS)
        };
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(delay_ms as u64)) => {
                dispatcher.wake();
            }
            _ = wake.notified() => {
                dispatcher.wake();
            }
            _ = shutdown.changed() => {
                break;
            }
        }
    }
    dispatcher.stop();
    drain_in_flight(&mut in_flight, drain_budget, &mut report).await;
    if report.shutdown_timed_out {
        eprintln!(
            "Native decision dispatcher shutdown timed out; {} claimed jobs remain leased for restart reconciliation",
            report.unresolved
        );
    }
    report
}

#[cfg(test)]
mod tests;
