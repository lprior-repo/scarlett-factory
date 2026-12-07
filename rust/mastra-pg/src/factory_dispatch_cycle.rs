//! One claim cycle of the Factory decision dispatcher (`#claimAndStart`, `dist/rules/dispatcher.js`).
//! Each lane is sized by `plan_claims` against the slots already held, in the original order: pending
//! starts, then interactive decisions (counted against run slots taken by the starts), then automated
//! decisions (counted against run slots taken by interactive overflow), then bookkeeping. Interactive
//! claims past the reserve run in the run lane. Dispatching the claimed rows is not here.

use mastra_contracts::factory_dispatch_policy::{
    ClaimPlan, DecisionLane, SlotsInUse, batch_is_full, interactive_claim_lane, plan_claims,
};
use sqlx::PgPool;

use crate::factory_dispatch_leases::{
    DecisionClaim, DeferredDecisionRow, LeaseClaim, PendingStartRow, claim_deferred_decisions,
    claim_pending_starts,
};

/// Slots this process holds and the run-slot cap, as `#claimAndStart` reads them.
#[derive(Clone, Copy, Debug)]
pub struct CycleSlots {
    pub in_use: SlotsInUse,
    pub max_in_flight: usize,
}

/// Rows one cycle claimed, by the lane each now occupies.
#[derive(Debug, Default)]
pub struct CycleClaims {
    pub starts: Vec<PendingStartRow>,
    pub interactive: Vec<DeferredDecisionRow>,
    /// Automated decisions and interactive overflow, both on run slots.
    pub run: Vec<DeferredDecisionRow>,
    pub bookkeeping: Vec<DeferredDecisionRow>,
    /// A claim returned its whole limit, so more work may be waiting (`full` in `#claimAndStart`).
    pub full: bool,
}

/// Run one claim cycle against storage. Each lane is claimed only when its plan has capacity.
pub async fn claim_cycle(
    pool: &PgPool,
    lease: LeaseClaim<'_>,
    slots: CycleSlots,
) -> Result<CycleClaims, sqlx::Error> {
    let mut out = CycleClaims::default();
    let first = plan_claims(slots.in_use, slots.max_in_flight);
    let (starts, starts_full) = claim_starts(pool, lease, first.pending_starts).await?;
    out.starts = starts;
    out.full |= starts_full;
    let run_after_starts = slots.in_use.run + out.starts.len();
    let interactive_plan = plan_claims(
        SlotsInUse {
            run: run_after_starts,
            ..slots.in_use
        },
        slots.max_in_flight,
    );
    claim_interactive(pool, lease, &interactive_plan, &mut out).await?;
    let run_now = run_after_starts + out.run.len();
    let automated_plan = plan_claims(
        SlotsInUse {
            run: run_now,
            ..slots.in_use
        },
        slots.max_in_flight,
    );
    let (automated, automated_full) = claim_decisions(
        pool,
        lease,
        DecisionLane::Automated,
        automated_plan.automated,
    )
    .await?;
    out.run.extend(automated);
    out.full |= automated_full;
    let (bookkeeping, bookkeeping_full) =
        claim_decisions(pool, lease, DecisionLane::Bookkeeping, first.bookkeeping).await?;
    out.bookkeeping = bookkeeping;
    out.full |= bookkeeping_full;
    Ok(out)
}

/// Claim pending kickoffs up to `limit`, if the run lane has capacity.
async fn claim_starts(
    pool: &PgPool,
    lease: LeaseClaim<'_>,
    limit: Option<usize>,
) -> Result<(Vec<PendingStartRow>, bool), sqlx::Error> {
    let Some(limit) = limit else {
        return Ok((Vec::new(), false));
    };
    let rows = claim_pending_starts(pool, with_limit(lease, limit)).await?;
    let full = batch_is_full(rows.len(), limit);
    Ok((rows, full))
}

/// Claim interactive decisions; the first `interactive_reserve` stay interactive, the rest go to run.
async fn claim_interactive(
    pool: &PgPool,
    lease: LeaseClaim<'_>,
    plan: &ClaimPlan,
    out: &mut CycleClaims,
) -> Result<(), sqlx::Error> {
    let (rows, full) =
        claim_decisions(pool, lease, DecisionLane::Interactive, plan.interactive).await?;
    out.full |= full;
    for (index, row) in rows.into_iter().enumerate() {
        match interactive_claim_lane(index, plan) {
            DecisionLane::Interactive => out.interactive.push(row),
            _ => out.run.push(row),
        }
    }
    Ok(())
}

/// Claim deferred decisions in one lane up to `limit`, if the lane has capacity.
async fn claim_decisions(
    pool: &PgPool,
    lease: LeaseClaim<'_>,
    lane: DecisionLane,
    limit: Option<usize>,
) -> Result<(Vec<DeferredDecisionRow>, bool), sqlx::Error> {
    let Some(limit) = limit else {
        return Ok((Vec::new(), false));
    };
    let claim = DecisionClaim {
        lease: with_limit(lease, limit),
        lane: Some(lane),
    };
    let rows = claim_deferred_decisions(pool, claim).await?;
    let full = batch_is_full(rows.len(), limit);
    Ok((rows, full))
}

fn with_limit(lease: LeaseClaim<'_>, limit: usize) -> LeaseClaim<'_> {
    LeaseClaim {
        limit: i64::try_from(limit).unwrap_or(i64::MAX),
        ..lease
    }
}
