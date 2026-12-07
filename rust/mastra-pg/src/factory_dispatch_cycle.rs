//! Runs one dispatcher claim cycle against PostgreSQL. The stage order, limits and slot routing come
//! from `mastra_contracts::factory_dispatch_cycle::Cycle`; this module only issues the lease claims
//! for each stage and feeds the claimed counts back into the planner.

use crate::factory_dispatch_leases::{
    DecisionClaim, DeferredDecisionRow, LeaseClaim, PendingStartRow, claim_deferred_decisions,
    claim_pending_starts, next_claimable_at_ms,
};
use mastra_contracts::factory_dispatch_cycle::{Cycle, STAGES, Slot};
use mastra_contracts::factory_dispatch_policy::{SlotsInUse, next_cycle_delay_ms};
use sqlx::PgPool;

/// The claimant and the lease window applied to every row this cycle takes (epoch milliseconds).
#[derive(Clone, Copy, Debug)]
pub struct CycleLease<'a> {
    pub owner_id: &'a str,
    pub now_ms: i64,
    pub lease_expires_at_ms: i64,
}

/// A deferred decision claimed this cycle, with the slot it is held in.
#[derive(Clone, Debug)]
pub struct ClaimedDecision {
    pub slot: Slot,
    pub row: DeferredDecisionRow,
}

/// Everything one cycle claimed, the slots held afterwards, and the `#cycle` busy test.
#[derive(Clone, Debug, Default)]
pub struct CycleClaims {
    pub pending_starts: Vec<PendingStartRow>,
    pub decisions: Vec<ClaimedDecision>,
    pub slots: SlotsInUse,
    pub busy: bool,
}

/// Runs the claim stages in order, starting from `in_use` slots, and records each claim's result.
pub async fn claim_cycle(
    pool: &PgPool,
    lease: CycleLease<'_>,
    in_use: SlotsInUse,
) -> Result<CycleClaims, sqlx::Error> {
    let mut cycle = Cycle::new(in_use);
    let mut claims = CycleClaims::default();
    for stage in STAGES {
        let Some(request) = cycle.request(stage) else {
            continue;
        };
        let limit = i64::try_from(request.limit)
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let claim = LeaseClaim {
            owner_id: lease.owner_id,
            now_ms: lease.now_ms,
            lease_expires_at_ms: lease.lease_expires_at_ms,
            limit,
        };
        match stage.decision_lane() {
            None => {
                let rows = claim_pending_starts(pool, claim).await?;
                cycle.record(request, rows.len());
                claims.pending_starts.extend(rows);
            }
            Some(lane) => {
                let rows = claim_deferred_decisions(
                    pool,
                    DecisionClaim {
                        lease: claim,
                        lane: Some(lane),
                    },
                )
                .await?;
                let slots = cycle.record(request, rows.len());
                claims.decisions.extend(
                    slots
                        .into_iter()
                        .zip(rows)
                        .map(|(slot, row)| ClaimedDecision { slot, row }),
                );
            }
        }
    }
    claims.slots = cycle.slots();
    claims.busy = cycle.busy();
    Ok(claims)
}

/// Delay until the next cycle (`#cycle`): `POLL_MS` while busy; otherwise the earliest of the next
/// claimable time and, when a tool-result reconcile is owed, its reconcile due time, bounded to the
/// idle recheck window. `reconcile_due_ms` is `ReconcileClock::due_ms` while owed, `None` otherwise.
pub async fn cycle_delay_ms(
    pool: &PgPool,
    now_ms: i64,
    busy: bool,
    reconcile_due_ms: Option<i64>,
) -> Result<i64, sqlx::Error> {
    let due: Vec<i64> = next_claimable_at_ms(pool)
        .await?
        .into_iter()
        .chain(reconcile_due_ms)
        .collect();
    Ok(next_cycle_delay_ms(now_ms, busy, &due))
}
