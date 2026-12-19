use crate::pg::factory_dispatch_leases::{
    DecisionClaim, DeferredDecisionRow, LeaseClaim, PendingStartRow, claim_deferred_decisions,
    claim_pending_starts, claim_pending_starts_for_org, claim_supported_decisions,
    next_claimable_at_ms,
};
use scarlett_core::contracts::factory_dispatch_cycle::{Cycle, STAGES, Slot};
use scarlett_core::contracts::factory_dispatch_policy::{
    DispatchLimits, SlotsInUse, next_cycle_delay_ms,
};
use scarlett_core::guards;
use sqlx::{PgConnection, PgPool};

#[derive(Clone, Copy, Debug)]
pub struct CycleLease<'a> {
    pub owner_id: &'a str,
    pub now_ms: i64,
    pub lease_expires_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct ClaimedDecision {
    pub slot: Slot,
    pub row: DeferredDecisionRow,
}

#[derive(Clone, Debug, Default)]
pub struct CycleClaims {
    pub pending_starts: Vec<PendingStartRow>,
    pub decisions: Vec<ClaimedDecision>,
    pub slots: SlotsInUse,
    pub busy: bool,
}

pub async fn claim_cycle(
    pool: &PgPool,
    lease: CycleLease<'_>,
    in_use: SlotsInUse,
) -> Result<CycleClaims, sqlx::Error> {
    claim_cycle_with_limits(pool, lease, in_use, DispatchLimits::DEFAULT).await
}

pub async fn claim_cycle_with_limits(
    pool: &PgPool,
    lease: CycleLease<'_>,
    in_use: SlotsInUse,
    limits: DispatchLimits,
) -> Result<CycleClaims, sqlx::Error> {
    claim_cycle_inner(pool, lease, in_use, limits, None).await
}

/// Leases every stage inside one transaction. Any stage or validation failure drops
/// the transaction, so no row stays leased (or has its attempt count bumped) for a
/// cycle whose claims the caller never receives.
async fn claim_cycle_inner(
    pool: &PgPool,
    lease: CycleLease<'_>,
    in_use: SlotsInUse,
    limits: DispatchLimits,
    org_id: Option<&str>,
) -> Result<CycleClaims, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let claims = claim_stages(&mut tx, lease, in_use, limits, org_id).await?;
    tx.commit().await?;
    Ok(claims)
}

async fn claim_stages(
    conn: &mut PgConnection,
    lease: CycleLease<'_>,
    in_use: SlotsInUse,
    limits: DispatchLimits,
    org_id: Option<&str>,
) -> Result<CycleClaims, sqlx::Error> {
    let mut cycle = Cycle::with_limits(in_use, limits);
    let mut claims = CycleClaims {
        pending_starts: Vec::with_capacity(
            scarlett_core::contracts::factory_dispatch_policy::BATCH_SIZE,
        ),
        decisions: Vec::with_capacity(
            scarlett_core::contracts::factory_dispatch_policy::BATCH_SIZE * 3,
        ),
        ..CycleClaims::default()
    };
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
                let rows = match org_id {
                    Some(org_id) => claim_pending_starts_for_org(&mut *conn, claim, org_id).await?,
                    None => claim_pending_starts(&mut *conn, claim).await?,
                };
                let slots = cycle.record_batch(request, rows.len());
                if rows.len() > request.limit || slots.len() != rows.len() {
                    return Err(sqlx::Error::Protocol(
                        "pending start batch exceeded its slot request".to_owned(),
                    ));
                }
                if rows.iter().any(|row| {
                    row.lease_owner
                        .as_deref()
                        .and_then(crate::pg::factory_dispatch_leases::claim_generation)
                        .is_none_or(|generation| {
                            !guards::current(row.claim_generation, generation.get())
                        })
                }) {
                    return Err(sqlx::Error::Protocol(
                        "pending start lease generation mismatch".to_owned(),
                    ));
                }
                claims.pending_starts.extend(rows);
            }
            Some(lane) => {
                let decision_claim = DecisionClaim {
                    lease: claim,
                    lane: Some(lane),
                };
                let rows = match org_id {
                    Some(org_id) => {
                        claim_supported_decisions(&mut *conn, decision_claim, org_id).await?
                    }
                    None => claim_deferred_decisions(&mut *conn, decision_claim).await?,
                };
                let slots = cycle.record_batch(request, rows.len());
                if rows.len() > request.limit || slots.len() != rows.len() {
                    return Err(sqlx::Error::Protocol(
                        "decision batch exceeded its slot request".to_owned(),
                    ));
                }
                for (slot, row) in slots.into_iter().zip(rows) {
                    let supplied = row
                        .lease_owner
                        .as_deref()
                        .and_then(crate::pg::factory_dispatch_leases::claim_generation)
                        .map(crate::pg::factory_dispatch_leases::ClaimGeneration::get);
                    if supplied
                        .is_none_or(|supplied| !guards::current(row.claim_generation, supplied))
                    {
                        return Err(sqlx::Error::Protocol(
                            "decision lease generation mismatch".to_owned(),
                        ));
                    }
                    claims.decisions.push(ClaimedDecision { slot, row });
                }
            }
        }
    }
    claims.slots = cycle.slots();
    claims.busy = cycle.busy();
    Ok(claims)
}

pub async fn claim_supported_cycle_with_limits(
    pool: &PgPool,
    lease: CycleLease<'_>,
    in_use: SlotsInUse,
    limits: DispatchLimits,
    org_id: &str,
) -> Result<CycleClaims, sqlx::Error> {
    claim_cycle_inner(pool, lease, in_use, limits, Some(org_id)).await
}

pub async fn cycle_delay_ms(
    pool: &PgPool,
    now_ms: i64,
    busy: bool,
    reconcile_due_ms: Option<i64>,
) -> Result<i64, sqlx::Error> {
    let due = next_claimable_at_ms(pool)
        .await?
        .into_iter()
        .chain(reconcile_due_ms)
        .min();
    Ok(next_cycle_delay_ms(now_ms, busy, due.as_slice()))
}
