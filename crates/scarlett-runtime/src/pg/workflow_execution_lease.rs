use std::time::Duration;

use scarlett_core::contracts::workflow_recovery::{
    DEFAULT_LEASE_TTL_MS, PriorLease, lease_after_takeover, normalize_lease_ttl_ms,
    renew_interval_ms,
};
use sqlx::PgPool;
use tokio::time::{Instant, sleep};

use crate::pg::{
    workflow_owner_leases::{
        RunOwnershipRecord, WorkflowOwnerLeaseError, claim_run_ownership, get_run_ownership,
        release_live_run_ownership, renew_run_ownership,
    },
    workflow_write_fence::RunWriteFence,
};

pub struct WorkflowLeaseRequest<'a> {
    pub run_id: &'a str,
    pub owner_id: &'a str,
    pub lease_ttl_ms: Option<f64>,
    pub force: bool,
    pub back_off: bool,
}

#[derive(Debug)]
pub enum LeasedWorkflowRun<T> {
    Contended(Option<RunOwnershipRecord>),
    Settled(T),
    /// The callback completed after this lease stopped owning the run.
    LostOwnership(T),
}

pub async fn with_workflow_run_lease<T>(
    pool: &PgPool,
    request: WorkflowLeaseRequest<'_>,
    run: impl for<'f> AsyncFnOnce(RunWriteFence<'f>) -> T,
) -> Result<LeasedWorkflowRun<T>, WorkflowOwnerLeaseError> {
    let previous = if request.back_off {
        match get_run_ownership(pool, request.run_id).await {
            Ok(previous) => previous,
            Err(error) => {
                log::debug!("Failed to read the previous workflow run ownership lease: {error}");
                None
            }
        }
    } else {
        None
    };
    let base_ms = normalize_lease_ttl_ms(request.lease_ttl_ms, DEFAULT_LEASE_TTL_MS);
    let lease = lease_after_takeover(
        base_ms,
        previous.as_ref().map(|record| PriorLease {
            expires_at: record.lease_expires_at,
            updated_at: record.updated_at,
            live: record.live,
        }),
    );
    let claimed_at = Instant::now();
    let claim = claim_run_ownership(
        pool,
        request.run_id,
        request.owner_id,
        lease.lease_ms,
        request.force,
        None,
    )
    .await?;
    let (true, Some(record)) = (claim.acquired, claim.record.as_ref()) else {
        return Ok(LeasedWorkflowRun::Contended(claim.record));
    };
    if previous.is_some_and(|owner| owner.lease_expires_at.is_some() && !owner.live) {
        log::warn!(
            "Took over workflow run {} after its ownership lease lapsed (previous: {:?} ms, new: {} ms)",
            request.run_id,
            lease.previous_lease_ms,
            lease.lease_ms
        );
    }
    let fence = RunWriteFence {
        run_id: &record.run_id,
        generation: record.generation,
        owner_id: &record.owner_id,
    };
    let operation = run(fence);
    tokio::pin!(operation);
    let (result, lost_during_execution) = tokio::select! {
        result = &mut operation => (result, false),
        () = renew_until_lost(pool, fence, lease.lease_ms, claimed_at) => (operation.await, true),
    };
    let released =
        release_live_run_ownership(pool, fence.run_id, fence.generation, fence.owner_id).await?;
    if lost_during_execution || !released {
        Ok(LeasedWorkflowRun::LostOwnership(result))
    } else {
        Ok(LeasedWorkflowRun::Settled(result))
    }
}

async fn renew_until_lost(
    pool: &PgPool,
    fence: RunWriteFence<'_>,
    lease_ms: i64,
    mut renewed_at: Instant,
) {
    let interval = Duration::from_millis(renew_interval_ms(lease_ms).unsigned_abs());
    let lease_duration = Duration::from_millis(lease_ms.unsigned_abs());
    let mut failing = false;
    loop {
        sleep(interval).await;
        let sent_at = Instant::now();
        if !failing && sent_at.duration_since(renewed_at) >= lease_duration {
            log::warn!(
                "Workflow run {} went without renewing its {} ms ownership lease",
                fence.run_id,
                lease_ms
            );
        }
        match renew_run_ownership(
            pool,
            fence.run_id,
            fence.generation,
            fence.owner_id,
            lease_ms,
        )
        .await
        {
            Ok(result) if result.renewed => {
                renewed_at = sent_at;
                failing = false;
            }
            Ok(result) => {
                if !result.record.is_some_and(|owner| {
                    owner.generation == fence.generation
                        && owner.owner_id == fence.owner_id
                        && owner.lease_expires_at.is_none()
                }) {
                    log::warn!("Lost the ownership lease of workflow run {}", fence.run_id);
                }
                return;
            }
            Err(error) => {
                failing = true;
                log::warn!("Failed to renew workflow run ownership lease: {error}");
            }
        }
    }
}
