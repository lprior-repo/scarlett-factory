//! Durable request budget for one logical controller turn.
//!
//! A logical turn owns one row, keyed by `(thread, resource, logical turn id)`,
//! holding the provider rounds and request tokens it may still spend. The first
//! reservation opens the row from the caller's figures; every later reservation
//! ignores the caller's figures and debits the stored ones, so a restarted
//! process resumes the same allowance instead of starting a new one. Other
//! turns in the same thread keep separate rows: nothing here is a thread cap.
//!
//! `reserve_turn_request` debits one round and the request's tokens in a single
//! transaction that also verifies the run fence, and commits before the caller
//! sends anything to the provider. Nothing ever credits a row back: a provider
//! failure, a crash after the commit, a commit whose acknowledgement is lost and
//! a retried reservation all leave the request counted as spent.

use sqlx::{PgPool, Postgres, Transaction};
use thiserror::Error;

use crate::pg::controller_turn_messages::TurnScope;
use crate::pg::memory_threads::FENCES;
use crate::pg::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_claim_fence};

pub const MAX_LOGICAL_TURN_ID_BYTES: usize = 256;

const SCHEMA_LOCK_KEY: &str = "scarlett_controller_turn_budgets_schema";

const BUDGETS_PRESENT: &str =
    "SELECT to_regclass('public.scarlett_controller_turn_budgets') IS NOT NULL";

const CREATE_BUDGETS: &str = "CREATE TABLE public.scarlett_controller_turn_budgets (
    thread_id text NOT NULL REFERENCES public.scarlett_threads(id) ON DELETE CASCADE,
    resource_id text NOT NULL,
    logical_turn_id text NOT NULL,
    initial_rounds bigint NOT NULL,
    initial_tokens bigint NOT NULL,
    remaining_rounds bigint NOT NULL,
    remaining_tokens bigint NOT NULL,
    PRIMARY KEY (thread_id, resource_id, logical_turn_id),
    CONSTRAINT scarlett_controller_turn_budgets_id_check
        CHECK (octet_length(logical_turn_id) BETWEEN 1 AND 256),
    CONSTRAINT scarlett_controller_turn_budgets_allowance_check
        CHECK (initial_rounds >= 0 AND initial_tokens >= 0
            AND remaining_rounds BETWEEN 0 AND initial_rounds
            AND remaining_tokens BETWEEN 0 AND initial_tokens)
)";

// The thread row is read, not locked: reserving must not queue behind a
// concurrent transcript save. Reading it is the scope fence: a thread that is
// absent, or no longer held by the budget's resource, opens and debits nothing.
const OPEN_BUDGET: &str = r#"INSERT INTO public.scarlett_controller_turn_budgets
        (thread_id, resource_id, logical_turn_id,
         initial_rounds, initial_tokens, remaining_rounds, remaining_tokens)
    SELECT t.id, t."resourceId", $3, $4, $5, $4, $5
      FROM public.scarlett_threads t
     WHERE t.id = $1 AND t."resourceId" = $2
    ON CONFLICT (thread_id, resource_id, logical_turn_id) DO NOTHING"#;

// One statement checks and debits both counters under the row lock, so
// concurrent reservations can neither both pass a check nor overspend.
const DEBIT_BUDGET: &str = r#"UPDATE public.scarlett_controller_turn_budgets b
       SET remaining_rounds = b.remaining_rounds - 1,
           remaining_tokens = b.remaining_tokens - $4
     WHERE b.thread_id = $1 AND b.resource_id = $2 AND b.logical_turn_id = $3
       AND b.remaining_rounds >= 1 AND b.remaining_tokens >= $4
       AND EXISTS (SELECT 1 FROM public.scarlett_threads t
                    WHERE t.id = b.thread_id AND t."resourceId" = b.resource_id)
 RETURNING b.remaining_rounds, b.remaining_tokens"#;

const HELD_BUDGET: &str = r#"SELECT b.remaining_rounds, b.remaining_tokens
      FROM public.scarlett_controller_turn_budgets b
     WHERE b.thread_id = $1 AND b.resource_id = $2 AND b.logical_turn_id = $3
       AND EXISTS (SELECT 1 FROM public.scarlett_threads t
                    WHERE t.id = b.thread_id AND t."resourceId" = b.resource_id)"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnBudget {
    pub remaining_rounds: i64,
    pub remaining_tokens: i64,
}

#[derive(Debug, Error)]
pub enum TurnBudgetError {
    #[error(
        "Logical turn id must be 1 to {} bytes without NUL",
        MAX_LOGICAL_TURN_ID_BYTES
    )]
    InvalidTurnId,
    #[error("Turn budget figures must not be negative")]
    NegativeAmount,
    #[error("Thread {thread_id} not found in resource {resource_id}; no turn budget can be held")]
    ScopeNotFound {
        thread_id: String,
        resource_id: String,
    },
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    ensure_schema_in(&mut tx).await?;
    tx.commit().await
}

pub async fn ensure_schema_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(SCHEMA_LOCK_KEY)
        .execute(&mut **tx)
        .await?;
    let present: bool = sqlx::query_scalar(BUDGETS_PRESENT)
        .fetch_one(&mut **tx)
        .await?;
    if !present {
        sqlx::query(CREATE_BUDGETS).execute(&mut **tx).await?;
    }
    Ok(())
}

/// Debits one provider round and `request_tokens` from the logical turn's
/// durable budget and returns what remains, or `None` when either counter
/// cannot cover the request, in which case nothing is debited.
///
/// `opening` seeds the row only when it does not exist yet. An `Err` means the
/// caller must not send the request; a debit that did commit stays debited.
pub async fn reserve_turn_request(
    pool: &PgPool,
    scope: TurnScope<'_>,
    logical_turn_id: &str,
    opening: TurnBudget,
    request_tokens: i64,
    fence: Option<RunWriteFence<'_>>,
) -> Result<Option<TurnBudget>, TurnBudgetError> {
    if logical_turn_id.is_empty()
        || logical_turn_id.len() > MAX_LOGICAL_TURN_ID_BYTES
        || logical_turn_id.contains('\0')
    {
        return Err(TurnBudgetError::InvalidTurnId);
    }
    if opening.remaining_rounds < 0 || opening.remaining_tokens < 0 || request_tokens < 0 {
        return Err(TurnBudgetError::NegativeAmount);
    }
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_claim_fence(&mut tx, FENCES, fence, "reserveTurnRequest").await?;
    }
    sqlx::query(OPEN_BUDGET)
        .bind(scope.thread_id)
        .bind(scope.resource_id)
        .bind(logical_turn_id)
        .bind(opening.remaining_rounds)
        .bind(opening.remaining_tokens)
        .execute(&mut *tx)
        .await?;
    let debited: Option<(i64, i64)> = sqlx::query_as(DEBIT_BUDGET)
        .bind(scope.thread_id)
        .bind(scope.resource_id)
        .bind(logical_turn_id)
        .bind(request_tokens)
        .fetch_optional(&mut *tx)
        .await?;
    let remaining = match debited {
        Some((remaining_rounds, remaining_tokens)) => Some(TurnBudget {
            remaining_rounds,
            remaining_tokens,
        }),
        None => {
            let held: Option<(i64, i64)> = sqlx::query_as(HELD_BUDGET)
                .bind(scope.thread_id)
                .bind(scope.resource_id)
                .bind(logical_turn_id)
                .fetch_optional(&mut *tx)
                .await?;
            if held.is_none() {
                return Err(TurnBudgetError::ScopeNotFound {
                    thread_id: scope.thread_id.to_owned(),
                    resource_id: scope.resource_id.to_owned(),
                });
            }
            None
        }
    };
    tx.commit().await?;
    Ok(remaining)
}
