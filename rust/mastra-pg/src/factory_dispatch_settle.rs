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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admission {
    Execute,
    NeedsApproval,
}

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

#[derive(Clone, Copy, Debug)]
pub struct PgGitlabAuthoringRetryStore<'a> {
    pub pool: &'a PgPool,
}

impl DecisionStore for PgGitlabAuthoringRetryStore<'_> {
    type Error = sqlx::Error;

    async fn renew(
        &self,
        identity: LeaseIdentity<'_>,
        lease_expires_at_ms: i64,
        now_ms: i64,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r#"UPDATE factory_gitlab_authoring_retries
                   SET lease_expires_at=to_timestamp($5::float8/1000),
                       updated_at=to_timestamp($6::float8/1000)
                   WHERE decision_id=$1::uuid AND org_id=$2 AND factory_project_id=$3
                     AND status='leased' AND lease_owner=$4"#,
        )
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(lease_expires_at_ms as f64)
        .bind(now_ms as f64)
        .execute(self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    fn propose(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        self.settle(identity, "proposed", now_ms)
    }

    fn complete(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        self.settle(identity, "succeeded", now_ms)
    }

    fn supersede(
        &self,
        identity: LeaseIdentity<'_>,
        now_ms: i64,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        self.settle(identity, "superseded", now_ms)
    }

    async fn postpone(
        &self,
        identity: LeaseIdentity<'_>,
        available_at_ms: i64,
        now_ms: i64,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r#"UPDATE factory_gitlab_authoring_retries
                   SET status='pending', attempts=GREATEST(0,attempts-1),
                       available_at=to_timestamp($5::float8/1000), lease_owner=NULL,
                       lease_expires_at=NULL, updated_at=to_timestamp($6::float8/1000)
                   WHERE decision_id=$1::uuid AND org_id=$2 AND factory_project_id=$3
                     AND status='leased' AND lease_owner=$4"#,
        )
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(available_at_ms as f64)
        .bind(now_ms as f64)
        .execute(self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn fail(
        &self,
        identity: LeaseIdentity<'_>,
        failure: DecisionFailure<'_>,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
                r#"UPDATE factory_gitlab_authoring_retries SET
                    status=CASE WHEN $5::bool THEN 'failed' ELSE 'retry' END,
                    delivery_generation=delivery_generation+CASE WHEN NOT $5::bool AND $6::bool THEN 1 ELSE 0 END,
                    available_at=to_timestamp($7::float8/1000), lease_owner=NULL, lease_expires_at=NULL,
                    last_error=$8, failure_code=$9,
                    completed_at=CASE WHEN $5::bool THEN to_timestamp($10::float8/1000) END,
                    failure_occurrence=failure_occurrence+CASE WHEN $5::bool THEN 1 ELSE 0 END,
                    updated_at=to_timestamp($10::float8/1000)
                 WHERE decision_id=$1::uuid AND org_id=$2 AND factory_project_id=$3
                   AND status='leased' AND lease_owner=$4"#,
            )
            .bind(identity.id)
            .bind(identity.org_id)
            .bind(identity.factory_project_id)
            .bind(identity.owner_id)
            .bind(failure.terminal)
            .bind(failure.advance_delivery_generation)
            .bind(failure.available_at_ms as f64)
            .bind(failure.last_error)
            .bind(failure.failure_code)
            .bind(failure.now_ms as f64)
            .execute(self.pool)
            .await?;
        Ok(result.rows_affected() == 1)
    }
}

impl PgGitlabAuthoringRetryStore<'_> {
    async fn settle(
        &self,
        identity: LeaseIdentity<'_>,
        status: &'static str,
        now_ms: i64,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            r#"UPDATE factory_gitlab_authoring_retries
               SET status=$5, lease_owner=NULL, lease_expires_at=NULL,
                   completed_at=to_timestamp($6::float8/1000), updated_at=to_timestamp($6::float8/1000)
               WHERE decision_id=$1::uuid AND org_id=$2 AND factory_project_id=$3
                 AND status='leased' AND lease_owner=$4"#,
        )
        .bind(identity.id)
        .bind(identity.org_id)
        .bind(identity.factory_project_id)
        .bind(identity.owner_id)
        .bind(status)
        .bind(now_ms as f64)
        .execute(self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }
}
