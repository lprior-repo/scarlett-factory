use std::sync::Arc;
use std::time::Duration;

use factory_feed::broker::Broker;
use factory_feed::dispatch_wake::subscribe_dispatch_wakes;
use factory_run_start::pending_start::{PendingStart, RunEffects, dispatch_pending_start};
use factory_run_start::session::SessionSource;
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

use crate::dispatcher::Dispatcher;
use crate::effects::SystemClock;
use crate::pending_store::PgPendingStartStore;
use crate::slots::SlotsLedger;

pub const CYCLE_WARNING: &str = "[Factory] decision dispatch cycle failed";
pub const SETTLE_WARNING: &str = "[Factory] failed to settle a claimed decision";

pub struct Serve<'a, DE, PE, R> {
    pub dispatcher: &'a mut Dispatcher,
    pub broker: &'a dyn Broker,
    pub origin: &'a str,
    pub wake: Arc<Notify>,
    pub shutdown: &'a mut watch::Receiver<bool>,
    pub decision_effects: &'a mut DE,
    pub pending_effects: &'a mut PE,
    pub pending_sessions: &'a mut R,
    pub pending_store_owner: String,
    pub pending_timeout_ms: u64,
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

#[allow(clippy::too_many_arguments)]
fn spawn_settlements<DE, PE, R>(
    in_flight: &mut JoinSet<bool>,
    claims: CycleClaims,
    dispatcher: &Dispatcher,
    ledger: &SlotsLedger,
    wake: &Arc<Notify>,
    decision_effects: &DE,
    pending_effects: &PE,
    pending_sessions: &R,
    pending_store_owner: &str,
    pending_timeout_ms: u64,
) where
    DE: DecisionEffects + Clone + Send + Sync + 'static,
    PE: RunEffects + Clone + Send + 'static,
    R: SessionSource + Clone + Send + 'static,
{
    let pool = dispatcher.pool().clone();
    let owner = dispatcher.owner().to_owned();
    let cycle_now_ms = SystemClock::now_ms();
    for claimed in claims.decisions {
        let effects = decision_effects.clone();
        let ledger = ledger.clone();
        let pool = pool.clone();
        let wake = wake.clone();
        let owner = owner.clone();
        in_flight.spawn(async move {
            let store = PgDecisionStore { pool: &pool };
            let attempt = DispatchAttempt {
                owner_id: &owner,
                cycle_now_ms,
                clock: &SystemClock,
                lease_ms: LEASE_MS,
            };
            let worked = match dispatch_decision(&store, &effects, &claimed.row, attempt).await {
                Ok(Outcome::Completed) | Ok(Outcome::Proposed) | Ok(Outcome::Settled(_)) => true,
                Err(_) => {
                    eprintln!("{SETTLE_WARNING} {}", claimed.row.id);
                    false
                }
            };
            ledger.release(claimed.slot);
            wake.notify_one();
            worked
        });
    }
    for row in claims.pending_starts {
        let record = pending_start_from_row(row);
        let mut effects = pending_effects.clone();
        let mut sessions = pending_sessions.clone();
        let ledger = ledger.clone();
        let wake = wake.clone();
        let mut pending_store = PgPendingStartStore {
            pool: pool.clone(),
            owner_id: pending_store_owner.to_owned(),
        };
        in_flight.spawn(async move {
            let worked = dispatch_pending_start(
                &mut pending_store,
                &mut effects,
                &mut sessions,
                &record,
                SystemClock::now_ms(),
                pending_timeout_ms,
            )
            .await
            .is_ok();
            ledger.release(Slot::Run);
            wake.notify_one();
            worked
        });
    }
}

pub async fn serve<DE, PE, R>(ctx: Serve<'_, DE, PE, R>) -> u64
where
    DE: DecisionEffects + Clone + Send + Sync + 'static,
    PE: RunEffects + Clone + Send + 'static,
    R: SessionSource + Clone + Send + 'static,
{
    let Serve {
        dispatcher,
        broker,
        origin,
        wake,
        shutdown,
        decision_effects,
        pending_effects,
        pending_sessions,
        pending_store_owner,
        pending_timeout_ms,
    } = ctx;
    let mut settled: u64 = 0;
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
        let claims = match dispatcher.run_cycle(now_ms).await {
            Ok(claims) => {
                spawn_settlements(
                    &mut in_flight,
                    claims.clone(),
                    dispatcher,
                    &ledger,
                    &wake,
                    decision_effects,
                    pending_effects,
                    pending_sessions,
                    &pending_store_owner,
                    pending_timeout_ms,
                );
                claims
            }
            Err(error) => {
                eprintln!("{CYCLE_WARNING} {error}");
                CycleClaims::default()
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
        if *shutdown.borrow() {
            break;
        }
        let busy = claims.busy || in_flight_busy(ledger.snapshot());
        let delay_ms = if busy {
            POLL_MS
        } else {
            dispatcher
                .next_delay_ms(now_ms, false, None)
                .await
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
    while let Some(joined) = in_flight.join_next().await {
        if joined.unwrap_or(false) {
            settled += 1;
        }
    }
    settled
}
