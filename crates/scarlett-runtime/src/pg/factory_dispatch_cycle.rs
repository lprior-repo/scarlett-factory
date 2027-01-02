use crate::pg::factory_dispatch_leases::{
    DecisionClaim, DeferredDecisionRow, LeaseClaim, PendingStartRow, claim_deferred_decisions,
    claim_executed_decisions, claim_executed_starts, claim_supported_decisions, next_claimable_at_ms,
};
use scarlett_core::contracts::factory_dispatch_cycle::{Cycle, Request, STAGES, Slot};
use scarlett_core::contracts::factory_dispatch_policy::{
    DecisionLane, DispatchLimits, SlotsInUse, next_cycle_delay_ms,
};
use scarlett_core::guards;
use sqlx::{PgConnection, PgPool};

#[path = "improvement_capacity.rs"]
mod improvement_capacity;

#[derive(Clone, Copy, Debug)]
pub struct CycleLease<'a> {
    pub owner_id: &'a str,
    pub now_ms: i64,
    pub lease_expires_at_ms: i64,
}

/// Which rows a cycle may lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimScope {
    All,
    /// Only rows that settle or recover a run that already executed. None of
    /// these claims begins a run or a model call.
    ExecutedRuns,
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
    claim_scoped_cycle(pool, lease, in_use, limits, None, ClaimScope::All).await
}

/// Leases every stage inside one transaction. Any stage or validation failure drops
/// the transaction, so no row stays leased (or has its attempt count bumped) for a
/// cycle whose claims the caller never receives.
pub async fn claim_scoped_cycle(
    pool: &PgPool,
    lease: CycleLease<'_>,
    in_use: SlotsInUse,
    limits: DispatchLimits,
    org_id: Option<&str>,
    scope: ClaimScope,
) -> Result<CycleClaims, sqlx::Error> {
    let share = match std::env::var_os(crate::goals::GOALS_FILE_ENV) {
        Some(path) => crate::goals::load(std::path::Path::new(&path)).await
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?.improvement_share_percent,
        None => 20,
    };
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('factory-dispatch-capacity', 0))").execute(&mut *tx).await?;
    let claims = claim_stages(&mut tx, lease, in_use, limits, org_id, scope, share).await?;
    tx.commit().await?;
    Ok(claims)
}

async fn claim_stages(
    conn: &mut PgConnection,
    lease: CycleLease<'_>,
    in_use: SlotsInUse,
    limits: DispatchLimits,
    org_id: Option<&str>,
    scope: ClaimScope,
    share: u8,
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
        let claim = stage_claim(lease, request)?;
        match stage.decision_lane() {
            None => {
                claim_pending_stage(conn, &mut cycle, &mut claims, request, claim, org_id, scope, limits, share)
                    .await?;
            }
            Some(lane) => {
                claim_decision_stage(
                    conn,
                    &mut cycle,
                    &mut claims,
                    request,
                    claim,
                    lane,
                    org_id,
                    scope,
                    limits,
                    share,
                )
                .await?;
            }
        }
    }
    claims.slots = cycle.slots();
    claims.busy = cycle.busy();
    Ok(claims)
}

fn stage_claim(lease: CycleLease<'_>, request: Request) -> Result<LeaseClaim<'_>, sqlx::Error> {
    let limit =
        i64::try_from(request.limit).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    Ok(LeaseClaim {
        owner_id: lease.owner_id,
        now_ms: lease.now_ms,
        lease_expires_at_ms: lease.lease_expires_at_ms,
        limit,
    })
}

async fn claim_pending_stage(
    conn: &mut PgConnection,
    cycle: &mut Cycle,
    claims: &mut CycleClaims,
    request: Request,
    claim: LeaseClaim<'_>,
    org_id: Option<&str>,
    scope: ClaimScope,
    limits: DispatchLimits,
    share: u8,
) -> Result<(), sqlx::Error> {
    let rows = if scope == ClaimScope::ExecutedRuns {
        claim_executed_starts(&mut *conn, claim, org_id).await?
    } else {
        let predicate = improvement_capacity::predicate(conn, improvement_capacity::ClaimKind::Pending, limits.max_in_flight, share).await?;
        let filter = match org_id { Some(_) => format!("org_id=$5 AND message IS NOT NULL AND ({predicate})"), None => predicate };
        let mut rows = Vec::new();
        for _ in 0..claim.limit {
            let one = LeaseClaim { limit: 1, ..claim };
            let next = crate::pg::factory_dispatch_leases::claim_starts(&mut *conn, one, &filter, org_id).await?;
            if next.is_empty() { break; }
            rows.extend(next);
        }
        rows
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
            .is_none_or(|generation| !guards::current(row.claim_generation, generation.get()))
    }) {
        return Err(sqlx::Error::Protocol(
            "pending start lease generation mismatch".to_owned(),
        ));
    }
    claims.pending_starts.extend(rows);
    Ok(())
}

async fn claim_decision_stage(
    conn: &mut PgConnection,
    cycle: &mut Cycle,
    claims: &mut CycleClaims,
    request: Request,
    claim: LeaseClaim<'_>,
    lane: DecisionLane,
    org_id: Option<&str>,
    scope: ClaimScope,
    limits: DispatchLimits,
    share: u8,
) -> Result<(), sqlx::Error> {
    let decision_claim = DecisionClaim {
        lease: claim,
        lane: Some(lane),
    };
    let rows = if scope == ClaimScope::ExecutedRuns {
        claim_executed_decisions(&mut *conn, decision_claim, org_id).await?
    } else if lane == DecisionLane::Bookkeeping {
        match org_id {
            Some(org) => claim_supported_decisions(&mut *conn, decision_claim, org).await?,
            None => claim_deferred_decisions(&mut *conn, decision_claim).await?,
        }
    } else {
        let predicate = improvement_capacity::predicate(conn, improvement_capacity::ClaimKind::Decision, limits.max_in_flight, share).await?;
        let lane_filter = crate::pg::factory_dispatch_leases::lane_predicate(Some(lane));
        let supported = if org_id.is_some() { crate::pg::factory_dispatch_leases::SUPPORTED } else { "TRUE" };
        let filter = format!("({lane_filter}) AND ({supported}) AND ({predicate})");
        let mut rows = Vec::new();
        for _ in 0..claim.limit {
            let one = LeaseClaim { limit: 1, ..claim };
            let next = crate::pg::factory_dispatch_leases::claim_decisions(&mut *conn, one, &filter, org_id).await?;
            if next.is_empty() { break; }
            rows.extend(next);
        }
        rows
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
        if supplied.is_none_or(|supplied| !guards::current(row.claim_generation, supplied)) {
            return Err(sqlx::Error::Protocol(
                "decision lease generation mismatch".to_owned(),
            ));
        }
        claims.decisions.push(ClaimedDecision { slot, row });
    }
    Ok(())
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
