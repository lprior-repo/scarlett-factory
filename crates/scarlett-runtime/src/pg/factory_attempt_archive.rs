use std::io::{self, Write};

use sqlx::{Acquire, Postgres, Transaction};
use thiserror::Error;

use crate::{
    funding_policy::{FundingAuthorization, FundingPolicyError},
    pg::work_item_funding::{
        AttemptIdentity, FundingError, ReservationStatus, release_retry_in, reserve_retry_in,
    },
    run_start::lineage::{
        LineageError, PendingAttemptIdentity, advance_pending_attempt, lock_pending_attempt,
        next_attempt_ordinal, next_generation,
    },
};

const MIGRATION: &str =
    include_str!("../../../../migrations/factory-work-item-attempt-archive.sql");
const MAX_EFFECT_HISTORY_BYTES: usize = 1_048_576;
const MAX_TIMESTAMP_MILLIS: i64 = 253_402_300_799_999;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MovedParentBoundary {
    Seal,
    Deliver,
}

impl MovedParentBoundary {
    fn as_str(self) -> &'static str {
        match self {
            Self::Seal => "seal",
            Self::Deliver => "deliver",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AttemptRetirement {
    pub identity: AttemptIdentity,
    pub observed_parent: String,
    pub provider_funding_scope: String,
    pub logical_turn_id: String,
    pub effect_history: serde_json::Value,
    pub boundary: MovedParentBoundary,
    pub now_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExhaustionReason {
    GenerationExhausted,
    BudgetExhausted,
}

impl ExhaustionReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::GenerationExhausted => "generation-exhausted",
            Self::BudgetExhausted => "budget-exhausted",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetirementOutcome {
    Queued {
        successor: AttemptIdentity,
        available_at_ms: i64,
    },
    Exhausted {
        reason: ExhaustionReason,
    },
    Stale,
}

#[derive(Debug, Error)]
pub enum AttemptArchiveError {
    #[error("Moved-parent retry authorization does not match this work item")]
    AuthorizationMismatch,
    #[error("Moved-parent effect history is invalid or too large")]
    InvalidEffectHistory,
    #[error("Moved-parent retry timing or amount exceeds supported storage range")]
    InvalidRetryPolicy,
    #[error(transparent)]
    FundingPolicy(#[from] FundingPolicyError),
    #[error(transparent)]
    Funding(#[from] FundingError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("Moved-parent retry lineage is invalid")]
    Lineage,
}

pub async fn ensure_schema_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(MIGRATION).execute(&mut **tx).await?;
    Ok(())
}

struct RetryPlan {
    successor: AttemptIdentity,
    available_at_ms: i64,
    reservation_amount: i64,
    project_limit: Option<i64>,
}

enum RetryPlanError {
    Exhausted,
    Invalid(AttemptArchiveError),
}

enum ReserveStep {
    Reserved,
    BudgetExhausted,
}

pub async fn retire_moved_parent_attempt(
    tx: &mut Transaction<'_, Postgres>,
    input: AttemptRetirement,
    authorization: &FundingAuthorization,
) -> Result<RetirementOutcome, AttemptArchiveError> {
    validate_input(&input, authorization)?;
    let Some(lineage_identity) = lock_lineage(tx, &input).await? else {
        return Ok(RetirementOutcome::Stale);
    };
    let pinned_parent = input
        .identity
        .parent
        .as_deref()
        .ok_or(AttemptArchiveError::AuthorizationMismatch)?;
    if input.observed_parent == pinned_parent {
        return Ok(RetirementOutcome::Stale);
    }
    let plan = match retry_plan(&input, authorization) {
        Ok(plan) => plan,
        Err(RetryPlanError::Exhausted) => {
            return terminalize(tx, &input, ExhaustionReason::GenerationExhausted).await;
        }
        Err(RetryPlanError::Invalid(error)) => return Err(error),
    };
    let generation = plan.successor.work_item_generation;
    let available_at_ms = plan.available_at_ms;
    match reserve_successor(tx, &input, &lineage_identity, pinned_parent, &plan).await? {
        ReserveStep::Reserved => {}
        ReserveStep::BudgetExhausted => {
            return terminalize(tx, &input, ExhaustionReason::BudgetExhausted).await;
        }
    }
    queue_retry(tx, &input, generation, available_at_ms).await?;
    Ok(RetirementOutcome::Queued {
        successor: plan.successor,
        available_at_ms,
    })
}

async fn lock_lineage(
    tx: &mut Transaction<'_, Postgres>,
    input: &AttemptRetirement,
) -> Result<Option<PendingAttemptIdentity>, AttemptArchiveError> {
    let identity = PendingAttemptIdentity {
        pending_start_id: input.identity.pending_start_id.clone(),
        org_id: input.identity.org_id.clone(),
        factory_project_id: input.identity.factory_project_id.clone(),
        work_item_id: input.identity.work_item_id.clone(),
        lease_owner: input.identity.lease_owner.clone(),
        claim_generation: input.identity.claim_generation,
    };
    let Some(lineage) = lock_pending_attempt(tx, &identity).await? else {
        return Ok(None);
    };
    if lineage.work_item_generation != input.identity.work_item_generation
        || lineage.attempt_ordinal != input.identity.attempt_ordinal
        || Some(lineage.observed_parent.as_str()) != input.identity.parent.as_deref()
    {
        return Ok(None);
    }
    Ok(Some(identity))
}

fn retry_plan(
    input: &AttemptRetirement,
    authorization: &FundingAuthorization,
) -> Result<RetryPlan, RetryPlanError> {
    let generation = match next_generation(input.identity.work_item_generation) {
        Ok(next) => next,
        Err(LineageError::CounterExhausted) => return Err(RetryPlanError::Exhausted),
        Err(_) => {
            return Err(RetryPlanError::Invalid(AttemptArchiveError::Lineage));
        }
    };
    let generation_cap = i64::from(authorization.retry_policy().generation_cap());
    if input.identity.work_item_generation >= generation_cap {
        return Err(RetryPlanError::Exhausted);
    }
    let ordinal = match next_attempt_ordinal(input.identity.attempt_ordinal) {
        Ok(next) => next,
        Err(LineageError::CounterExhausted) => return Err(RetryPlanError::Exhausted),
        Err(_) => {
            return Err(RetryPlanError::Invalid(AttemptArchiveError::Lineage));
        }
    };
    let delay = i64::try_from(authorization.retry_policy().retry_delay_ms())
        .map_err(|_| RetryPlanError::Invalid(AttemptArchiveError::InvalidRetryPolicy))?;
    let available_at_ms = input
        .now_ms
        .checked_add(delay)
        .filter(|available_at| *available_at <= MAX_TIMESTAMP_MILLIS)
        .ok_or(RetryPlanError::Invalid(
            AttemptArchiveError::InvalidRetryPolicy,
        ))?;
    let reservation_amount = i64::try_from(authorization.retry_policy().reservation_microusd())
        .map_err(|_| RetryPlanError::Invalid(AttemptArchiveError::InvalidRetryPolicy))?;
    let project_limit = authorization
        .project_limit_microusd()
        .map(i64::try_from)
        .transpose()
        .map_err(|_| RetryPlanError::Invalid(AttemptArchiveError::InvalidRetryPolicy))?;
    let successor = AttemptIdentity {
        pending_start_id: input.identity.pending_start_id.clone(),
        org_id: input.identity.org_id.clone(),
        factory_project_id: input.identity.factory_project_id.clone(),
        work_item_id: input.identity.work_item_id.clone(),
        work_item_generation: generation,
        attempt_ordinal: ordinal,
        parent: Some(input.observed_parent.clone()),
        lease_owner: input.identity.lease_owner.clone(),
        claim_generation: input.identity.claim_generation,
    };
    Ok(RetryPlan {
        successor,
        available_at_ms,
        reservation_amount,
        project_limit,
    })
}

async fn reserve_successor(
    tx: &mut Transaction<'_, Postgres>,
    input: &AttemptRetirement,
    lineage_identity: &PendingAttemptIdentity,
    pinned_parent: &str,
    plan: &RetryPlan,
) -> Result<ReserveStep, AttemptArchiveError> {
    let retired = release_retry_in(tx, &input.identity).await?;
    if retired.status != ReservationStatus::Released {
        return Err(FundingError::ReservationConflict.into());
    }
    let mut retry = (&mut **tx).begin().await?;
    let advanced = advance_pending_attempt(
        &mut retry,
        lineage_identity,
        input.identity.work_item_generation,
        pinned_parent,
        input.identity.attempt_ordinal,
        &input.observed_parent,
        plan.successor.attempt_ordinal,
    )
    .await?;
    if !advanced {
        retry.rollback().await?;
        return Err(sqlx::Error::Protocol(
            "locked moved-parent lineage changed before advance".into(),
        )
        .into());
    }
    match reserve_retry_in(
        &mut retry,
        &plan.successor,
        plan.reservation_amount,
        plan.project_limit,
    )
    .await
    {
        Ok(reservation) if reservation.identity == plan.successor => {
            retry.commit().await?;
            Ok(ReserveStep::Reserved)
        }
        Ok(_) => {
            retry.rollback().await?;
            Err(FundingError::ReservationConflict.into())
        }
        Err(FundingError::InsufficientFunds { .. } | FundingError::ProjectLimitReached { .. }) => {
            retry.rollback().await?;
            Ok(ReserveStep::BudgetExhausted)
        }
        Err(error) => {
            retry.rollback().await?;
            Err(error.into())
        }
    }
}

async fn queue_retry(
    tx: &mut Transaction<'_, Postgres>,
    input: &AttemptRetirement,
    generation: i64,
    available_at_ms: i64,
) -> Result<(), AttemptArchiveError> {
    insert_archive(
        tx,
        input,
        &input.effect_history,
        "retrying",
        None,
        Some(available_at_ms),
    )
    .await?;
    let queued = sqlx::query(
        "UPDATE factory_pending_starts
         SET status = 'retry', available_at = to_timestamp($7::float8 / 1000.0),
             lease_owner = NULL, lease_expires_at = NULL, updated_at = clock_timestamp()
         WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
           AND status = 'leased' AND lease_owner = $4 AND claim_generation = $5
           AND lease_expires_at > clock_timestamp() AND work_item_generation = $6",
    )
    .bind(&input.identity.pending_start_id)
    .bind(&input.identity.org_id)
    .bind(&input.identity.factory_project_id)
    .bind(&input.identity.lease_owner)
    .bind(input.identity.claim_generation)
    .bind(generation)
    .bind(available_at_ms)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if queued != 1 {
        return Err(sqlx::Error::Protocol(
            "moved-parent pending start lost its lease before queue".into(),
        )
        .into());
    }
    Ok(())
}

async fn terminalize(
    tx: &mut Transaction<'_, Postgres>,
    input: &AttemptRetirement,
    reason: ExhaustionReason,
) -> Result<RetirementOutcome, AttemptArchiveError> {
    let retired = release_retry_in(tx, &input.identity).await?;
    if retired.status != ReservationStatus::Released {
        return Err(FundingError::ReservationConflict.into());
    }
    let outcome = match reason {
        ExhaustionReason::GenerationExhausted => "exhausted-generation",
        ExhaustionReason::BudgetExhausted => "exhausted-budget",
    };
    insert_archive(
        tx,
        input,
        &input.effect_history,
        outcome,
        Some(reason.as_str()),
        None,
    )
    .await?;
    let failed = sqlx::query(
        "UPDATE factory_pending_starts
         SET status = 'failed', lease_owner = NULL, lease_expires_at = NULL,
             updated_at = clock_timestamp()
         WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
           AND status = 'leased' AND lease_owner = $4 AND claim_generation = $5
           AND lease_expires_at > clock_timestamp()",
    )
    .bind(&input.identity.pending_start_id)
    .bind(&input.identity.org_id)
    .bind(&input.identity.factory_project_id)
    .bind(&input.identity.lease_owner)
    .bind(input.identity.claim_generation)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if failed != 1 {
        return Err(sqlx::Error::Protocol(
            "moved-parent pending start lost its lease before terminalization".into(),
        )
        .into());
    }
    Ok(RetirementOutcome::Exhausted { reason })
}

async fn insert_archive(
    tx: &mut Transaction<'_, Postgres>,
    input: &AttemptRetirement,
    effect_history: &serde_json::Value,
    outcome: &str,
    terminal_reason: Option<&str>,
    available_at_ms: Option<i64>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_work_item_attempt_archive
         (pending_start_id, org_id, factory_project_id, work_item_id,
          work_item_generation, attempt_ordinal, parent, observed_parent, boundary, outcome,
          terminal_reason, lease_owner, claim_generation, effect_history, available_at, retired_at)
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14,
                 COALESCE(to_timestamp($15::float8 / 1000.0), to_timestamp($16::float8 / 1000.0)),
                 to_timestamp($16::float8 / 1000.0))",
    )
    .bind(&input.identity.pending_start_id)
    .bind(&input.identity.org_id)
    .bind(&input.identity.factory_project_id)
    .bind(&input.identity.work_item_id)
    .bind(input.identity.work_item_generation)
    .bind(input.identity.attempt_ordinal)
    .bind(input.identity.parent.as_deref())
    .bind(&input.observed_parent)
    .bind(input.boundary.as_str())
    .bind(outcome)
    .bind(terminal_reason)
    .bind(&input.identity.lease_owner)
    .bind(input.identity.claim_generation)
    .bind(effect_history)
    .bind(available_at_ms)
    .bind(input.now_ms)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn validate_input(
    input: &AttemptRetirement,
    authorization: &FundingAuthorization,
) -> Result<(), AttemptArchiveError> {
    input.identity.validate()?;
    if input
        .identity
        .parent
        .as_deref()
        .is_none_or(|parent| !valid_git_oid(parent))
        || !valid_git_oid(&input.observed_parent)
        || !(0..=MAX_TIMESTAMP_MILLIS).contains(&input.now_ms)
        || !valid_text(&input.provider_funding_scope, 256)
        || !valid_text(&input.logical_turn_id, 256)
        || input.identity.org_id != authorization.org_id()
        || input.identity.factory_project_id != authorization.project_id()
        || input.identity.work_item_id != authorization.work_item_id()
        || input.provider_funding_scope != authorization.provider_funding_scope()
        || input.logical_turn_id != authorization.logical_turn_id()
    {
        return Err(AttemptArchiveError::AuthorizationMismatch);
    }
    serde_json::to_writer(LimitedWriter::default(), &input.effect_history)
        .map_err(|_| AttemptArchiveError::InvalidEffectHistory)?;
    Ok(())
}

#[derive(Default)]
struct LimitedWriter {
    bytes_written: usize,
}

impl Write for LimitedWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let next = self
            .bytes_written
            .checked_add(bytes.len())
            .filter(|size| *size <= MAX_EFFECT_HISTORY_BYTES)
            .ok_or_else(|| io::Error::other("effect history exceeds configured bound"))?;
        self.bytes_written = next;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn valid_text(value: &str, max_bytes: usize) -> bool {
    !value.is_empty() && value.len() <= max_bytes && !value.contains('\0')
}
fn valid_git_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
