use std::{
    future::Future,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use sqlx::PgPool;
use thiserror::Error;
use tokio::{
    sync::{oneshot, watch},
    time::{MissedTickBehavior, interval, timeout},
};

use crate::fleet_workspace::{WorkspaceError, WorkspaceFence, WorkspaceScopes};
use crate::pg::fleet::{
    self, FleetError, FleetReceipt, FleetReservation, PromotionOutcome, ReservationFence,
    ReserveOutcome, ReserveRequest, TerminalOutcome,
};

const RETRY_DELAY_MS: i64 = 1_000;
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
const OWNER_ID_PREFIX: &str = "fleet-work:";

#[derive(Clone, Debug)]
pub struct TurnPreparationContext {
    pub reservation: FleetReservation,
    pub workspace_owner_id: String,
}

impl TurnPreparationContext {
    pub fn fence_workspace(
        &self,
        scopes: &WorkspaceScopes,
        checkout: &Path,
    ) -> Result<WorkspaceFence, WorkspaceError> {
        scopes.fence_for_reservation(
            &self.reservation.fence.repo_id,
            &self.workspace_owner_id,
            checkout,
            &self.reservation.fence,
        )
    }
}

#[derive(Debug)]
pub enum ProviderOutcome<T, E> {
    Succeeded(T),
    Failed(E),
    Cancelled,
    Uncertain(E),
}

#[derive(Debug)]
pub enum TurnExecution<T, E> {
    Deferred {
        available_at_ms: i64,
    },
    PreparationFailed {
        error: E,
    },
    Completed {
        output: T,
        receipt: FleetReceipt,
    },
    Failed {
        error: E,
        receipt: FleetReceipt,
    },
    KickoffFailed {
        error: E,
        receipt: FleetReceipt,
    },
    Cancelled {
        receipt: FleetReceipt,
    },
    Charged {
        error: Option<E>,
        reason: ChargeReason,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeReason {
    OwnershipLost,
    RenewalUnconfirmed,
    ProviderOutcomeUncertain,
    CleanupUnconfirmed,
    SupervisorFailed,
}

#[derive(Debug, Error)]
pub enum TurnLeaseError {
    #[error("fleet ledger operation failed")]
    Ledger(#[from] FleetError),
    #[error("turn lease supervisor stopped before returning its result")]
    SupervisorStopped,
    #[error("turn lease supervisor task failed")]
    SupervisorFailed,
    #[error("fleet rejected turn admission: {0:?}")]
    Rejected(scarlett_core::fleet::BlockReason),
}

#[derive(Debug)]
#[allow(
    clippy::large_enum_variant,
    reason = "moved once per call; boxing would add an allocation"
)]
pub enum ReserveTurnOutcome {
    Granted(ReservedTurn),
    Waiting { available_at_ms: i64 },
    Rejected(scarlett_core::fleet::BlockReason),
}

/// A reservation acquired before opening a provider run.
#[derive(Debug)]
pub struct ReservedTurn {
    reservation: FleetReservation,
    request: OwnedRequest,
}

impl ReservedTurn {
    pub fn reservation(&self) -> &FleetReservation {
        &self.reservation
    }

    pub fn request(&self) -> ReserveRequest<'_> {
        self.request.borrowed()
    }
}

#[derive(Clone, Debug)]
struct OwnedRequest {
    reservation_id: String,
    work_id: String,
    owner_id: String,
    repo_id: String,
    role: String,
    provider: String,
    model: String,
    effort: Option<String>,
    model_tier: scarlett_core::fleet::ModelTier,
    resources: scarlett_core::fleet::ResourceCharge,
    reserved_slots: u16,
    lease_ms: i64,
}

impl OwnedRequest {
    fn from_request(request: &ReserveRequest<'_>) -> Self {
        Self {
            reservation_id: request.reservation_id.to_owned(),
            work_id: request.work_id.to_owned(),
            owner_id: work_scoped_owner_id(request.owner_id, request.work_id),
            repo_id: request.repo_id.to_owned(),
            role: request.role.to_owned(),
            provider: request.provider.to_owned(),
            model: request.model.to_owned(),
            effort: request.effort.map(str::to_owned),
            model_tier: request.model_tier,
            resources: request.resources,
            reserved_slots: request.reserved_slots,
            lease_ms: request.lease_ms,
        }
    }

    fn borrowed(&self) -> ReserveRequest<'_> {
        ReserveRequest {
            reservation_id: &self.reservation_id,
            work_id: &self.work_id,
            owner_id: &self.owner_id,
            repo_id: &self.repo_id,
            role: &self.role,
            provider: &self.provider,
            model: &self.model,
            effort: self.effort.as_deref(),
            model_tier: self.model_tier,
            resources: self.resources,
            reserved_slots: self.reserved_slots,
            lease_ms: self.lease_ms,
        }
    }
}

pub fn work_scoped_owner_id(workspace_owner_id: &str, work_id: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"scarlett-fleet-work-owner-v1\0");
    hasher.update(&workspace_owner_id.len().to_be_bytes());
    hasher.update(workspace_owner_id.as_bytes());
    hasher.update(&work_id.len().to_be_bytes());
    hasher.update(work_id.as_bytes());
    format!("{OWNER_ID_PREFIX}{}", hasher.finalize().to_hex())
}

pub fn retry_at_ms(now_ms: i64) -> i64 {
    now_ms.saturating_add(RETRY_DELAY_MS)
}

pub async fn release_reserved_turn(
    pool: &PgPool,
    schema: &str,
    reserved: ReservedTurn,
) -> Result<(), TurnLeaseError> {
    let receipt = release_pre_provider(
        pool,
        schema,
        &reserved.reservation.fence,
        TerminalOutcome::Cancelled,
    )
    .await?;
    if receipt.is_some() {
        Ok(())
    } else {
        Err(TurnLeaseError::SupervisorFailed)
    }
}

pub async fn reserve_turn(
    pool: &PgPool,
    schema: &str,
    request: ReserveRequest<'_>,
) -> Result<ReserveTurnOutcome, TurnLeaseError> {
    let request = OwnedRequest::from_request(&request);
    match fleet::reserve(pool, schema, request.borrowed()).await? {
        ReserveOutcome::Granted(reservation) => Ok(ReserveTurnOutcome::Granted(ReservedTurn {
            reservation,
            request,
        })),
        ReserveOutcome::Waiting(_) => Ok(ReserveTurnOutcome::Waiting {
            available_at_ms: retry_at_ms(current_time_ms()),
        }),
        ReserveOutcome::Rejected(reason) => Ok(ReserveTurnOutcome::Rejected(reason)),
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_turn<G, Prep, PrepFut, Kickoff, KickoffFut, Provider, ProviderFut, T, E>(
    pool: &PgPool,
    schema: &str,
    request: ReserveRequest<'_>,
    workspace_owner_id: &str,
    worker_id: &str,
    provider_run_id: &str,
    prepare: Prep,
    kickoff: Kickoff,
    provider: Provider,
) -> Result<TurnExecution<T, E>, TurnLeaseError>
where
    G: Send + 'static,
    Prep: FnOnce(TurnPreparationContext) -> PrepFut + Send + 'static,
    PrepFut: Future<Output = Result<G, E>> + Send + 'static,
    Kickoff: FnOnce(G, TurnPreparationContext) -> KickoffFut + Send + 'static,
    KickoffFut: Future<Output = Result<G, E>> + Send + 'static,
    Provider: FnOnce(G, watch::Receiver<bool>) -> ProviderFut + Send + 'static,
    ProviderFut: Future<Output = ProviderOutcome<T, E>> + Send + 'static,
    T: Send + 'static,
    E: Send + 'static,
{
    let reserved = match reserve_turn(pool, schema, request).await? {
        ReserveTurnOutcome::Granted(reserved) => reserved,
        ReserveTurnOutcome::Waiting { available_at_ms } => {
            return Ok(TurnExecution::Deferred { available_at_ms });
        }
        ReserveTurnOutcome::Rejected(reason) => return Err(TurnLeaseError::Rejected(reason)),
    };
    execute_reserved_turn(
        pool,
        schema,
        reserved,
        workspace_owner_id,
        worker_id,
        provider_run_id,
        prepare,
        kickoff,
        provider,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_reserved_turn<
    G,
    Prep,
    PrepFut,
    Kickoff,
    KickoffFut,
    Provider,
    ProviderFut,
    T,
    E,
>(
    pool: &PgPool,
    schema: &str,
    reserved: ReservedTurn,
    workspace_owner_id: &str,
    worker_id: &str,
    provider_run_id: &str,
    prepare: Prep,
    kickoff: Kickoff,
    provider: Provider,
) -> Result<TurnExecution<T, E>, TurnLeaseError>
where
    G: Send + 'static,
    Prep: FnOnce(TurnPreparationContext) -> PrepFut + Send + 'static,
    PrepFut: Future<Output = Result<G, E>> + Send + 'static,
    Kickoff: FnOnce(G, TurnPreparationContext) -> KickoffFut + Send + 'static,
    KickoffFut: Future<Output = Result<G, E>> + Send + 'static,
    Provider: FnOnce(G, watch::Receiver<bool>) -> ProviderFut + Send + 'static,
    ProviderFut: Future<Output = ProviderOutcome<T, E>> + Send + 'static,
    T: Send + 'static,
    E: Send + 'static,
{
    let pool = pool.clone();
    let schema = schema.to_owned();
    let workspace_owner_id = workspace_owner_id.to_owned();
    let worker_id = worker_id.to_owned();
    let provider_run_id = provider_run_id.to_owned();
    let (sender, receiver) = oneshot::channel();
    let (cancel_sender, cancel_receiver) = oneshot::channel();
    tokio::spawn(async move {
        let result = run_supervised(
            &pool,
            &schema,
            reserved,
            &workspace_owner_id,
            &worker_id,
            &provider_run_id,
            cancel_receiver,
            prepare,
            kickoff,
            provider,
        )
        .await;
        let _ = sender.send(result);
    });
    let result = receiver
        .await
        .map_err(|_| TurnLeaseError::SupervisorStopped)?;
    drop(cancel_sender);
    result
}

#[allow(clippy::too_many_arguments)]
async fn run_supervised<G, Prep, PrepFut, Kickoff, KickoffFut, Provider, ProviderFut, T, E>(
    pool: &PgPool,
    schema: &str,
    reserved: ReservedTurn,
    workspace_owner_id: &str,
    worker_id: &str,
    provider_run_id: &str,
    mut caller_cancelled: oneshot::Receiver<()>,
    prepare: Prep,
    kickoff: Kickoff,
    provider: Provider,
) -> Result<TurnExecution<T, E>, TurnLeaseError>
where
    G: Send + 'static,
    Prep: FnOnce(TurnPreparationContext) -> PrepFut + Send + 'static,
    PrepFut: Future<Output = Result<G, E>> + Send + 'static,
    Kickoff: FnOnce(G, TurnPreparationContext) -> KickoffFut + Send + 'static,
    KickoffFut: Future<Output = Result<G, E>> + Send + 'static,
    Provider: FnOnce(G, watch::Receiver<bool>) -> ProviderFut + Send + 'static,
    ProviderFut: Future<Output = ProviderOutcome<T, E>> + Send + 'static,
    T: Send + 'static,
    E: Send + 'static,
{
    let request = &reserved.request;
    let reservation = reserved.reservation;

    if matches!(
        caller_cancelled.try_recv(),
        Ok(()) | Err(oneshot::error::TryRecvError::Closed)
    ) {
        return match release_pre_provider(
            pool,
            schema,
            &reservation.fence,
            TerminalOutcome::Cancelled,
        )
        .await?
        {
            Some(_) => Ok(TurnExecution::Deferred {
                available_at_ms: retry_at_ms(current_time_ms()),
            }),
            None => Ok(TurnExecution::Charged {
                error: None,
                reason: ChargeReason::CleanupUnconfirmed,
            }),
        };
    }
    let guard = match prepare(TurnPreparationContext {
        reservation: reservation.clone(),
        workspace_owner_id: workspace_owner_id.to_owned(),
    })
    .await
    {
        Ok(guard) => guard,
        Err(error) => {
            return match release_pre_provider(
                pool,
                schema,
                &reservation.fence,
                TerminalOutcome::Cancelled,
            )
            .await?
            {
                Some(_) => Ok(TurnExecution::PreparationFailed { error }),
                None => Ok(TurnExecution::Charged {
                    error: Some(error),
                    reason: ChargeReason::CleanupUnconfirmed,
                }),
            };
        }
    };

    if matches!(
        caller_cancelled.try_recv(),
        Ok(()) | Err(oneshot::error::TryRecvError::Closed)
    ) {
        drop(guard);
        return match release_pre_provider(
            pool,
            schema,
            &reservation.fence,
            TerminalOutcome::Cancelled,
        )
        .await?
        {
            Some(_) => Ok(TurnExecution::Deferred {
                available_at_ms: retry_at_ms(current_time_ms()),
            }),
            None => Ok(TurnExecution::Charged {
                error: None,
                reason: ChargeReason::CleanupUnconfirmed,
            }),
        };
    }
    let running =
        match fleet::promote(pool, schema, &reservation.fence, worker_id, provider_run_id).await? {
            PromotionOutcome::Promoted(running) => running,
            PromotionOutcome::Rejected(_) => {
                return match release_pre_provider(
                    pool,
                    schema,
                    &reservation.fence,
                    TerminalOutcome::Cancelled,
                )
                .await?
                {
                    Some(_) => Ok(TurnExecution::Deferred {
                        available_at_ms: retry_at_ms(current_time_ms()),
                    }),
                    None => Ok(TurnExecution::Charged {
                        error: None,
                        reason: ChargeReason::CleanupUnconfirmed,
                    }),
                };
            }
        };

    if matches!(
        caller_cancelled.try_recv(),
        Ok(()) | Err(oneshot::error::TryRecvError::Closed)
    ) {
        drop(guard);
        return match release_after_provider(
            pool,
            schema,
            &running.fence,
            TerminalOutcome::Cancelled,
        )
        .await?
        {
            Some(_) => Ok(TurnExecution::Deferred {
                available_at_ms: retry_at_ms(current_time_ms()),
            }),
            None => Ok(TurnExecution::Charged {
                error: None,
                reason: ChargeReason::CleanupUnconfirmed,
            }),
        };
    }
    let kickoff_context = TurnPreparationContext {
        reservation: running.clone(),
        workspace_owner_id: workspace_owner_id.to_owned(),
    };
    let guard = match kickoff(guard, kickoff_context).await {
        Ok(guard) => guard,
        Err(error) => {
            return match release_after_provider(
                pool,
                schema,
                &running.fence,
                TerminalOutcome::Failed,
            )
            .await?
            {
                Some(receipt) => Ok(TurnExecution::KickoffFailed { error, receipt }),
                None => Ok(TurnExecution::Charged {
                    error: Some(error),
                    reason: ChargeReason::CleanupUnconfirmed,
                }),
            };
        }
    };

    let (cancel_sender, cancel_receiver) = watch::channel(false);
    let mut provider_task = tokio::spawn(async move { provider(guard, cancel_receiver).await });
    let lease_ms = request
        .lease_ms
        .clamp(fleet::MIN_LEASE_MS, fleet::MAX_LEASE_MS) as u64;
    let heartbeat_ms = (lease_ms / 3).max(1);
    let mut heartbeat = interval(Duration::from_millis(heartbeat_ms));
    heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    heartbeat.tick().await;
    let mut ownership_lost = false;
    let mut renewal_unconfirmed = false;
    let mut caller_cancelled = caller_cancelled;
    let mut caller_is_gone = false;
    let provider_outcome = loop {
        tokio::select! {
            joined = &mut provider_task => break joined,
            result = &mut caller_cancelled, if !caller_is_gone => {
                caller_is_gone = true;
                let _ = cancel_sender.send(true);
                let _ = result;
            }
            _ = heartbeat.tick(), if !caller_is_gone && !ownership_lost && !renewal_unconfirmed => match timeout(
                Duration::from_millis(heartbeat_ms),
                fleet::renew(
                    pool,
                    schema,
                    &running.fence,
                    request.lease_ms.clamp(fleet::MIN_LEASE_MS, fleet::MAX_LEASE_MS),
                ),
            ).await {
                Ok(Ok(true)) => match timeout(
                    Duration::from_millis(heartbeat_ms),
                    fleet::observe_provider_running(
                        pool,
                        schema,
                        &running.fence,
                        worker_id,
                        provider_run_id,
                        request.lease_ms.clamp(fleet::MIN_LEASE_MS, fleet::MAX_LEASE_MS),
                    ),
                ).await {
                    Ok(Ok(true)) => {}
                    Ok(Ok(false)) => {
                        ownership_lost = true;
                        let _ = cancel_sender.send(true);
                    }
                    Ok(Err(_)) | Err(_) => {
                        renewal_unconfirmed = true;
                        let _ = cancel_sender.send(true);
                    }
                },
                Ok(Ok(false)) => {
                    ownership_lost = true;
                    let _ = cancel_sender.send(true);
                }
                Ok(Err(_)) | Err(_) => {
                    renewal_unconfirmed = true;
                    let _ = cancel_sender.send(true);
                }
            }
        }
    };
    let provider_outcome = match provider_outcome {
        Ok(outcome) => outcome,
        Err(_) => {
            return Ok(TurnExecution::Charged {
                error: None,
                reason: ChargeReason::SupervisorFailed,
            });
        }
    };
    if ownership_lost || renewal_unconfirmed {
        let reason = if ownership_lost {
            ChargeReason::OwnershipLost
        } else {
            ChargeReason::RenewalUnconfirmed
        };
        return Ok(TurnExecution::Charged {
            error: match provider_outcome {
                ProviderOutcome::Succeeded(_) | ProviderOutcome::Cancelled => None,
                ProviderOutcome::Failed(error) | ProviderOutcome::Uncertain(error) => Some(error),
            },
            reason,
        });
    }
    match provider_outcome {
        ProviderOutcome::Uncertain(error) => Ok(TurnExecution::Charged {
            error: Some(error),
            reason: ChargeReason::ProviderOutcomeUncertain,
        }),
        ProviderOutcome::Succeeded(output) => {
            match release_after_provider(pool, schema, &running.fence, TerminalOutcome::Succeeded)
                .await?
            {
                Some(receipt) => Ok(TurnExecution::Completed { output, receipt }),
                None => Ok(TurnExecution::Charged {
                    error: None,
                    reason: ChargeReason::CleanupUnconfirmed,
                }),
            }
        }
        ProviderOutcome::Failed(error) => {
            match release_after_provider(pool, schema, &running.fence, TerminalOutcome::Failed)
                .await?
            {
                Some(receipt) => Ok(TurnExecution::Failed { error, receipt }),
                None => Ok(TurnExecution::Charged {
                    error: Some(error),
                    reason: ChargeReason::CleanupUnconfirmed,
                }),
            }
        }
        ProviderOutcome::Cancelled => {
            match release_after_provider(pool, schema, &running.fence, TerminalOutcome::Cancelled)
                .await?
            {
                Some(receipt) => Ok(TurnExecution::Cancelled { receipt }),
                None => Ok(TurnExecution::Charged {
                    error: None,
                    reason: ChargeReason::CleanupUnconfirmed,
                }),
            }
        }
    }
}

async fn release_pre_provider(
    pool: &PgPool,
    schema: &str,
    fence: &ReservationFence,
    outcome: TerminalOutcome,
) -> Result<Option<FleetReceipt>, TurnLeaseError> {
    match timeout(
        CLEANUP_TIMEOUT,
        fleet::release(pool, schema, fence, outcome),
    )
    .await
    {
        Ok(result) => Ok(result?),
        Err(_) => Ok(None),
    }
}

async fn release_after_provider(
    pool: &PgPool,
    schema: &str,
    fence: &ReservationFence,
    outcome: TerminalOutcome,
) -> Result<Option<FleetReceipt>, TurnLeaseError> {
    release_pre_provider(pool, schema, fence, outcome).await
}

fn current_time_ms() -> i64 {
    let Ok(duration) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return 0;
    };
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::{retry_at_ms, work_scoped_owner_id};

    #[test]
    fn retry_deadline_is_finite_and_saturating() {
        assert_eq!(retry_at_ms(10), 1_010);
        assert_eq!(retry_at_ms(i64::MAX), i64::MAX);
    }

    #[test]
    fn owner_id_is_stable_bounded_and_scoped_to_lane_and_work() {
        let first = work_scoped_owner_id("lane-a", "work-1");
        assert_eq!(first, work_scoped_owner_id("lane-a", "work-1"));
        assert_ne!(first, work_scoped_owner_id("lane-a", "work-2"));
        assert_ne!(first, work_scoped_owner_id("lane-b", "work-1"));
        assert_eq!(first.len(), 11 + 64);
    }
}
