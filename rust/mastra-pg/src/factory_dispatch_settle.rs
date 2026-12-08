//! `#dispatchDecision` of `rules/dispatcher.js` against the decision store: one claimed decision
//! is approved, prepared, executed under its lease, completed, or settled as superseded,
//! postponed or failed. Board, session and Linear effects sit behind `DecisionEffects`; the store
//! writes sit behind `DecisionStore`, with the PostgreSQL implementation at the bottom.

use crate::factory_dispatch_cycle::ClaimedDecision;
use crate::factory_dispatch_lease_renewal::{LeaseError, LeaseFailure, with_lease};
use crate::factory_dispatch_leases::{
    DecisionFailure, DeferredDecisionRow, LeaseIdentity, complete_deferred_decision,
    fail_deferred_decision, postpone_deferred_decision, propose_deferred_decision,
    renew_deferred_decision, supersede_leased_decision,
};
use mastra_contracts::factory_dispatch_policy::SlotsInUse;
use mastra_contracts::factory_dispatch_settle::{AttemptError, Settled, settle_attempt};
use serde_json::Value;
use sqlx::PgPool;
use std::fmt::Display;

/// What the dispatcher needs to run one claimed decision: who claimed it, the clock, and the lease.
#[derive(Clone, Copy)]
pub struct DispatchAttempt<'a> {
    pub owner_id: &'a str,
    /// The cycle's `now`, which anchors backoff and postponement.
    pub cycle_now_ms: i64,
    /// Read once per persistence operation: each JS write takes its own `new Date()`.
    pub clock: &'a dyn WriteClock,
    pub lease_ms: i64,
}

/// The wall clock a persistence operation is stamped with, read when that operation is issued.
pub trait WriteClock: Sync {
    fn now_ms(&self) -> i64;
}

impl<F: Fn() -> i64 + Sync> WriteClock for F {
    fn now_ms(&self) -> i64 {
        self()
    }
}

/// Whether the decision may run now or must wait for a person's approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Execute,
    NeedsApproval,
}

/// How one claimed decision ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Completed,
    Proposed,
    Settled(Settled),
}

/// A settle write that could not be applied, or a failure text that could not be sanitized.
#[derive(Debug)]
pub enum SettleError<E> {
    Store(E),
    Sanitize(String),
}

/// The decision-row writes `#dispatchDecision` performs. Each returns whether the row was still
/// leased by this claimant; a `false` settles to the lease-lost message.
pub trait DecisionStore {
    type Error: Display + Send;

    fn renew(
        &self,
        identity: LeaseIdentity<'_>,
        lease_expires_at_ms: i64,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;
    fn propose(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;
    fn complete(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;
    fn supersede(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;
    fn postpone(
        &self,
        identity: LeaseIdentity<'_>,
        available_at_ms: i64,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;
    fn fail(
        &self,
        identity: LeaseIdentity<'_>,
        failure: DecisionFailure<'_>,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send;
}

/// The collaborators whose behaviour decides an attempt: board rules and effects.
pub trait DecisionEffects {
    /// Board-driven approval gate, consulted when the decision is not already approved and is not
    /// an untrusted pull-request event.
    fn admit(
        &self,
        row: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<Admission, AttemptError>> + Send;
    /// Work done before the lease is taken, such as superseding earlier proposals.
    fn prepare(
        &self,
        row: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send;
    /// The effect itself, run while the lease is renewed.
    fn execute(
        &self,
        row: &DeferredDecisionRow,
        cycle_now_ms: i64,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send;
}

enum Attempt {
    Completed,
    Proposed,
}

fn plain<E: Display>(error: E) -> AttemptError {
    AttemptError::plain(error.to_string())
}

fn decision_type(decision: &Value) -> Option<&str> {
    decision.get("type").and_then(Value::as_str)
}

/// The approval rule that needs no board state: an invoke or message driven by an untrusted pull
/// request event waits for approval unless it was already approved.
fn untrusted_pull_request_event(row: &DeferredDecisionRow) -> bool {
    matches!(
        decision_type(&row.decision),
        Some("invokeSkill" | "sendMessage")
    ) && row.decision.get("untrustedPullRequestEvent") == Some(&Value::Bool(true))
}

async fn needs_approval<E: DecisionEffects>(
    effects: &E,
    row: &DeferredDecisionRow,
) -> Result<bool, AttemptError> {
    if row.approved_at_ms.is_some() {
        return Ok(false);
    }
    if untrusted_pull_request_event(row) {
        return Ok(true);
    }
    Ok(effects.admit(row).await? == Admission::NeedsApproval)
}

async fn execute_leased<S: DecisionStore, E: DecisionEffects>(
    store: &S,
    effects: &E,
    row: &DeferredDecisionRow,
    attempt: DispatchAttempt<'_>,
    identity: LeaseIdentity<'_>,
) -> Result<(), AttemptError> {
    let renew = |expires_at_ms| store.renew(identity, expires_at_ms, attempt.clock.now_ms());
    let run = effects.execute(row, attempt.cycle_now_ms);
    match with_lease(attempt.lease_ms, renew, run).await {
        Ok(()) => Ok(()),
        Err(LeaseError::Effect(error)) => Err(error),
        Err(LeaseError::Lease(LeaseFailure::Lost)) => Err(AttemptError::plain(
            "Factory dispatch lease was lost during execution.",
        )),
        Err(LeaseError::Lease(LeaseFailure::Renewal(error))) => Err(plain(error)),
    }
}

async fn run_attempt<S: DecisionStore, E: DecisionEffects>(
    store: &S,
    effects: &E,
    row: &DeferredDecisionRow,
    attempt: DispatchAttempt<'_>,
    identity: LeaseIdentity<'_>,
    executed: &mut bool,
) -> Result<Attempt, AttemptError> {
    if decision_type(&row.decision) == Some("reject") {
        return Err(AttemptError::plain(
            "Deferred Factory decisions cannot reject.",
        ));
    }
    if needs_approval(effects, row).await? {
        return match store
            .propose(identity, attempt.clock.now_ms())
            .await
            .map_err(plain)?
        {
            true => Ok(Attempt::Proposed),
            false => Err(AttemptError::plain(
                "Factory decision lease was lost before approval could be requested.",
            )),
        };
    }
    effects.prepare(row).await?;
    execute_leased(store, effects, row, attempt, identity).await?;
    *executed = true;
    match store
        .complete(identity, attempt.clock.now_ms())
        .await
        .map_err(plain)?
    {
        true => Ok(Attempt::Completed),
        false => Err(AttemptError::plain(
            "Factory decision lease was lost before completion.",
        )),
    }
}

/// Writes the settle for an attempt that did not complete, returning what was written.
async fn settle<S: DecisionStore>(
    store: &S,
    row: &DeferredDecisionRow,
    attempt: DispatchAttempt<'_>,
    identity: LeaseIdentity<'_>,
    error: AttemptError,
    executed: bool,
) -> Result<Settled, SettleError<S::Error>> {
    let settled = settle_attempt(
        error,
        i64::from(row.attempts),
        attempt.cycle_now_ms,
        executed,
    )
    .map_err(|error| SettleError::Sanitize(error.to_string()))?;
    let now = attempt.clock.now_ms();
    let written = match &settled {
        Settled::Superseded => store.supersede(identity, now).await,
        Settled::Postponed { available_at_ms } => {
            store.postpone(identity, *available_at_ms, now).await
        }
        Settled::Failed(failure) => {
            let failure = DecisionFailure {
                terminal: failure.terminal,
                advance_delivery_generation: failure.advance_delivery_generation,
                available_at_ms: failure.available_at_ms,
                last_error: Some(&failure.last_error),
                failure_code: Some(failure.code.as_str()),
                now_ms: now,
            };
            store.fail(identity, failure).await
        }
    };
    written.map_err(SettleError::Store)?;
    Ok(settled)
}

/// Runs one claimed decision to its end and writes the outcome.
pub async fn dispatch_decision<S: DecisionStore, E: DecisionEffects>(
    store: &S,
    effects: &E,
    row: &DeferredDecisionRow,
    attempt: DispatchAttempt<'_>,
) -> Result<Outcome, SettleError<S::Error>> {
    let identity = LeaseIdentity {
        id: &row.id,
        org_id: &row.org_id,
        factory_project_id: &row.factory_project_id,
        owner_id: attempt.owner_id,
    };
    let mut executed = false;
    match run_attempt(store, effects, row, attempt, identity, &mut executed).await {
        Ok(Attempt::Completed) => Ok(Outcome::Completed),
        Ok(Attempt::Proposed) => Ok(Outcome::Proposed),
        Err(error) => settle(store, row, attempt, identity, error, executed)
            .await
            .map(Outcome::Settled),
    }
}

/// Runs a decision claimed into a slot and gives the slot back once it has settled, however it ended.
pub async fn dispatch_claimed<S: DecisionStore, E: DecisionEffects>(
    store: &S,
    effects: &E,
    claimed: &ClaimedDecision,
    attempt: DispatchAttempt<'_>,
    slots: &mut SlotsInUse,
) -> Result<Outcome, SettleError<S::Error>> {
    let outcome = dispatch_decision(store, effects, &claimed.row, attempt).await;
    slots.release(claimed.slot);
    outcome
}

/// The PostgreSQL decision store: each write is the lease-guarded statement in `factory_dispatch_leases`.
#[derive(Clone, Copy, Debug)]
pub struct PgDecisionStore<'a> {
    pub pool: &'a PgPool,
}

impl DecisionStore for PgDecisionStore<'_> {
    type Error = sqlx::Error;

    fn renew(
        &self,
        identity: LeaseIdentity<'_>,
        lease_expires_at_ms: i64,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        renew_deferred_decision(self.pool, identity, lease_expires_at_ms, now_ms)
    }

    fn propose(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        let write = propose_deferred_decision(self.pool, identity, now_ms);
        async move { write.await.map(|row| row.is_some()) }
    }

    fn complete(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        let write = complete_deferred_decision(self.pool, identity, now_ms);
        async move { write.await.map(|row| row.is_some()) }
    }

    fn supersede(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        let write = supersede_leased_decision(self.pool, identity, now_ms);
        async move { write.await.map(|row| row.is_some()) }
    }

    fn postpone(
        &self,
        identity: LeaseIdentity<'_>,
        available_at_ms: i64,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        let write = postpone_deferred_decision(self.pool, identity, available_at_ms, now_ms);
        async move { write.await.map(|row| row.is_some()) }
    }

    fn fail(
        &self,
        identity: LeaseIdentity<'_>,
        failure: DecisionFailure<'_>,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        let write = fail_deferred_decision(self.pool, identity, failure);
        async move { write.await.map(|row| row.is_some()) }
    }
}
