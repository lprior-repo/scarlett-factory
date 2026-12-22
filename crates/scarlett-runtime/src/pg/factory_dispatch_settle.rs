use crate::pg::factory_dispatch_cycle::ClaimedDecision;
use crate::pg::factory_dispatch_lease_renewal::{LeaseError, LeaseFailure, with_lease};
use crate::pg::factory_dispatch_leases::{
    DecisionFailure, DeferredDecisionRow, LeaseIdentity, complete_deferred_decision,
    fail_deferred_decision, postpone_deferred_decision, propose_deferred_decision,
    renew_deferred_decision, supersede_leased_decision,
};
use scarlett_core::contracts::factory_dispatch_policy::SlotsInUse;
use scarlett_core::contracts::factory_dispatch_settle::{AttemptError, Settled, settle_attempt};
use serde_json::Value;
use sqlx::PgPool;
use std::fmt::Display;

#[derive(Clone, Copy)]
pub struct DispatchAttempt<'a> {
    pub owner_id: &'a str,
    pub cycle_now_ms: i64,
    pub clock: &'a dyn WriteClock,
    pub lease_ms: i64,
}

pub trait WriteClock: Sync {
    fn now_ms(&self) -> i64;
}

impl<F: Fn() -> i64 + Sync> WriteClock for F {
    fn now_ms(&self) -> i64 {
        self()
    }
}

pub use scarlett_core::admission::Admission;

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Completed,
    Proposed,
    Settled(Settled),
}

#[derive(Debug)]
pub enum SettleError<E> {
    Store(E),
    Sanitize(String),
}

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

pub trait DecisionEffects {
    fn has_registered_child(
        &self,
        _row: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<bool, AttemptError>> + Send {
        std::future::ready(Ok(false))
    }

    fn admit(
        &self,
        row: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<Admission, AttemptError>> + Send;
    fn prepare(
        &self,
        row: &DeferredDecisionRow,
    ) -> impl Future<Output = Result<(), AttemptError>> + Send;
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
    if row.approved_at_ms.is_some() || effects.has_registered_child(row).await? {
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
        Err(LeaseError::Lease(failure)) => {
            match failure {
                LeaseFailure::Lost => log::warn!("Factory dispatch lease lost: {}", row.id),
                LeaseFailure::Renewal(_) => {
                    log::warn!("Factory dispatch lease renewal failed: {}", row.id);
                }
            }
            Err(AttemptError::Postponed {
                available_at_ms: None,
            })
        }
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
    let committed = written.map_err(SettleError::Store)?;
    if committed {
        Ok(settled)
    } else {
        // The fence rejected this settlement (lease lost, superseded, or expired
        // between the effect and the write). Report the miss instead of letting an
        // uncommitted settlement masquerade as Outcome::Settled.
        Err(SettleError::Sanitize(format!(
            "Fenced settlement {settled:?} missed the live lease for decision {}",
            row.id
        )))
    }
}

pub async fn dispatch_decision<S: DecisionStore, E: DecisionEffects>(
    store: &S,
    effects: &E,
    row: &DeferredDecisionRow,
    attempt: DispatchAttempt<'_>,
) -> Result<Outcome, SettleError<S::Error>> {
    let Some(owner_id) = row.lease_owner.as_deref() else {
        return Err(SettleError::Sanitize(
            "Claimed decision has no lease owner".to_owned(),
        ));
    };
    let identity = LeaseIdentity {
        id: &row.id,
        org_id: &row.org_id,
        factory_project_id: &row.factory_project_id,
        owner_id,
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const NOW: i64 = 1_796_644_800_000;

    struct FixedClock(i64);

    impl WriteClock for FixedClock {
        fn now_ms(&self) -> i64 {
            self.0
        }
    }

    #[derive(Default)]
    struct FakeStore {
        complete_commits: bool,
        postpone_commits: bool,
        renew_lost: bool,
        fail_calls: AtomicUsize,
        postpone_calls: AtomicUsize,
    }

    impl DecisionStore for FakeStore {
        type Error = String;

        fn renew(
            &self,
            _: LeaseIdentity<'_>,
            _: i64,
            _: i64,
        ) -> impl Future<Output = Result<bool, String>> + Send {
            std::future::ready(Ok(!self.renew_lost))
        }

        fn propose(
            &self,
            _: LeaseIdentity<'_>,
            _: i64,
        ) -> impl Future<Output = Result<bool, String>> + Send {
            std::future::ready(Ok(true))
        }

        fn complete(
            &self,
            _: LeaseIdentity<'_>,
            _: i64,
        ) -> impl Future<Output = Result<bool, String>> + Send {
            std::future::ready(Ok(self.complete_commits))
        }

        fn supersede(
            &self,
            _: LeaseIdentity<'_>,
            _: i64,
        ) -> impl Future<Output = Result<bool, String>> + Send {
            std::future::ready(Ok(true))
        }

        fn postpone(
            &self,
            _: LeaseIdentity<'_>,
            _: i64,
            _: i64,
        ) -> impl Future<Output = Result<bool, String>> + Send {
            self.postpone_calls.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(self.postpone_commits))
        }

        fn fail(
            &self,
            _: LeaseIdentity<'_>,
            _: DecisionFailure<'_>,
        ) -> impl Future<Output = Result<bool, String>> + Send {
            self.fail_calls.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(false))
        }
    }

    struct FakeEffects;

    impl DecisionEffects for FakeEffects {
        fn admit(
            &self,
            _: &DeferredDecisionRow,
        ) -> impl Future<Output = Result<Admission, AttemptError>> + Send {
            std::future::ready(Ok(Admission::Execute))
        }

        fn prepare(
            &self,
            _: &DeferredDecisionRow,
        ) -> impl Future<Output = Result<(), AttemptError>> + Send {
            std::future::ready(Ok(()))
        }

        fn execute(
            &self,
            _: &DeferredDecisionRow,
            _: i64,
        ) -> impl Future<Output = Result<(), AttemptError>> + Send {
            async {
                // Outlive the renewal period (lease_ms / 3) so renewal ticks fire.
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                Ok(())
            }
        }
    }

    fn row(id: &str) -> DeferredDecisionRow {
        DeferredDecisionRow {
            id: id.to_owned(),
            org_id: "org-1".to_owned(),
            factory_project_id: "project-1".to_owned(),
            evaluation_id: "eval-1".to_owned(),
            work_item_id: None,
            source_key: None,
            idempotency_key: format!("idem-{id}"),
            causal_chain: json!([]),
            actor: None,
            decision: json!({"type": "invokeSkill"}),
            status: "leased".to_owned(),
            attempts: 1,
            claim_generation: 1,
            delivery_generation: 0,
            failure_occurrence: 0,
            available_at_ms: NOW,
            lease_owner: Some("owner-1".to_owned()),
            lease_expires_at_ms: Some(NOW + 60_000),
            last_error: None,
            failure_code: None,
            approved_at_ms: None,
            approved_by: None,
            completed_at_ms: None,
            created_at_ms: NOW,
            updated_at_ms: NOW,
        }
    }

    fn attempt(clock: &FixedClock) -> DispatchAttempt<'_> {
        DispatchAttempt {
            owner_id: "owner-1",
            cycle_now_ms: NOW,
            clock,
            lease_ms: 60,
        }
    }

    fn assert_fence_miss(outcome: Result<Outcome, SettleError<String>>, row_id: &str) {
        match outcome {
            Err(SettleError::Sanitize(message)) => {
                assert!(message.contains(row_id), "missing row id: {message}");
                assert!(message.contains("missed the live lease"), "{message}");
            }
            other => panic!("expected a Sanitize fence miss, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn lease_lost_before_completion_reports_the_fence_miss() {
        let store = FakeStore {
            complete_commits: false,
            ..Default::default()
        };
        let clock = FixedClock(NOW);
        let row = row("decision-1");
        let outcome = dispatch_decision(&store, &FakeEffects, &row, attempt(&clock)).await;
        assert_fence_miss(outcome, "decision-1");
        assert_eq!(store.fail_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn committed_completion_still_reports_completed() {
        let store = FakeStore {
            complete_commits: true,
            ..Default::default()
        };
        let clock = FixedClock(NOW);
        let row = row("decision-2");
        let outcome = dispatch_decision(&store, &FakeEffects, &row, attempt(&clock)).await;
        assert!(matches!(outcome, Ok(Outcome::Completed)), "{outcome:?}");
    }

    #[tokio::test]
    async fn lease_lost_during_execution_reports_the_postpone_fence_miss() {
        let store = FakeStore {
            renew_lost: true,
            postpone_commits: false,
            ..Default::default()
        };
        let clock = FixedClock(NOW);
        let row = row("decision-3");
        let outcome = dispatch_decision(&store, &FakeEffects, &row, attempt(&clock)).await;
        assert_fence_miss(outcome, "decision-3");
        assert_eq!(store.postpone_calls.load(Ordering::SeqCst), 1);
    }
}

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
