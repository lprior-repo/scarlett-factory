use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;
use uuid::Uuid;

const MIGRATION: &str = include_str!("../../../../migrations/factory-work-item-funding.sql");
const MAX_OPERATOR_TEXT_BYTES: usize = 1024;
/// Whether ticket `t` was reserved under a lease that is still running. The
/// statement's start time precedes its snapshot, so a lease renewed in time is
/// never read as expired.
const LEASE_IS_LIVE: &str = "EXISTS (SELECT 1 FROM factory_pending_starts p \
     WHERE p.id = t.pending_start_id AND p.status = 'leased' \
     AND p.lease_owner = t.lease_owner AND p.claim_generation = t.claim_generation \
     AND p.lease_expires_at > statement_timestamp())";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptIdentity {
    pub pending_start_id: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub work_item_generation: i64,
    pub attempt_ordinal: i64,
    pub parent: Option<String>,
    pub lease_owner: String,
    pub claim_generation: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReservationStatus {
    Reserved,
    Released,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryReservation {
    pub identity: AttemptIdentity,
    pub granted_microusd: i64,
    pub remaining_microusd: i64,
    pub status: ReservationStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallStatus {
    Held,
    Unknown,
    Settled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallTicket {
    pub ticket_id: String,
    pub identity: AttemptIdentity,
    pub call_number: i64,
    pub provider: String,
    pub model: String,
    pub scope: String,
    pub reserved_microusd: i64,
    pub actual_microusd: Option<i64>,
    pub status: CallStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settlement {
    pub actual_microusd: i64,
    pub refunded_microusd: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct UnsettledTicket {
    pub ticket_id: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub call_number: i64,
    pub provider: String,
    pub model: String,
    pub reserved_microusd: i64,
    pub status: String,
    pub unknown_reason: Option<String>,
    pub lease_live: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// A call an operator settled at its whole reservation although it cost more.
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Overrun {
    pub ticket_id: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub charged_microusd: i64,
    pub true_microusd: i64,
    pub actor: String,
    pub reason: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reconciliation {
    pub settlement: Settlement,
    /// The ticket already had this exact charge, so nothing was written.
    pub already_settled: bool,
}

#[derive(Debug, Error)]
pub enum FundingError {
    #[error("Funding amount must be positive and within the supported range")]
    InvalidAmount,
    #[error("Attempt identity is malformed")]
    InvalidIdentity,
    #[error("Attempt identity does not match the current leased pending start and binding")]
    LeaseConflict,
    #[error("Work-item funding policy is not configured")]
    MissingPolicy,
    #[error("Configured work-item funding policy cannot be changed after initialization")]
    PolicyConflict,
    #[error(
        "Insufficient work-item funds: {available_microusd} available, {requested_microusd} requested"
    )]
    InsufficientFunds {
        available_microusd: i64,
        requested_microusd: i64,
    },
    #[error(
        "Insufficient project funds: {available_microusd} available, {requested_microusd} requested"
    )]
    ProjectLimitReached {
        available_microusd: i64,
        requested_microusd: i64,
    },
    #[error("The spending policy's generation cap of {cap} is reached")]
    GenerationCapReached { cap: u32 },
    #[error("No matching attempt reservation exists")]
    MissingReservation,
    #[error("Reservation identity or amount conflicts with its existing idempotency key")]
    ReservationConflict,
    #[error("Call reservation exceeds this attempt's remaining grant")]
    AttemptAllowanceExceeded,
    #[error("Call ticket identity or usage conflicts with its existing idempotency key")]
    TicketConflict,
    #[error("A provider call ticket already exists for this attempt and call number: {ticket_id}")]
    CallAlreadyReserved { ticket_id: String },
    #[error("Call ticket is already settled with a different actual charge")]
    SettlementConflict,
    #[error("No call ticket has this id")]
    MissingTicket,
    #[error(
        "Charge of {actual_microusd} micro-USD exceeds the {reserved_microusd} reserved for this ticket"
    )]
    ChargeAboveReservation {
        actual_microusd: i64,
        reserved_microusd: i64,
    },
    #[error(
        "A true amount is only recorded above the reservation, with the whole reservation charged"
    )]
    InvalidOverrun,
    #[error("The ticket's call may still be running under a live lease")]
    CallInProgress,
    #[error("Operator actor and reason must be non-empty, control-free and at most 1024 bytes")]
    InvalidOperatorText,
    #[error("Attempt has unresolved held or unknown provider calls")]
    UnresolvedCalls,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl AttemptIdentity {
    pub fn validate(&self) -> Result<(), FundingError> {
        if !valid_text(&self.pending_start_id, 36)
            || Uuid::parse_str(&self.pending_start_id).is_err()
            || !valid_text(&self.org_id, 256)
            || !valid_text(&self.factory_project_id, 256)
            || !valid_text(&self.work_item_id, 256)
            || self.work_item_generation <= 0
            || self.attempt_ordinal <= 0
            || self
                .parent
                .as_deref()
                .is_some_and(|parent| !valid_text(parent, 512))
            || !valid_text(&self.lease_owner, 512)
            || self.claim_generation <= 0
        {
            return Err(FundingError::InvalidIdentity);
        }
        Ok(())
    }
}

fn valid_text(value: &str, max_bytes: usize) -> bool {
    !value.is_empty() && value.len() <= max_bytes && !value.contains('\0')
}

pub async fn ensure_schema_in(tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(MIGRATION).execute(&mut **tx).await?;
    Ok(())
}

/// Installs an operator-approved work-item ceiling. An existing ceiling is immutable;
/// repeating the same value is idempotent.
pub async fn set_work_item_limit(
    pool: &PgPool,
    org_id: &str,
    factory_project_id: &str,
    work_item_id: &str,
    limit_microusd: i64,
) -> Result<(), FundingError> {
    let mut tx = pool.begin().await?;
    set_work_item_limit_in(
        &mut tx,
        org_id,
        factory_project_id,
        work_item_id,
        limit_microusd,
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn set_work_item_limit_in(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    factory_project_id: &str,
    work_item_id: &str,
    limit_microusd: i64,
) -> Result<(), FundingError> {
    validate_scope(org_id, factory_project_id, work_item_id)?;
    if limit_microusd < 0 {
        return Err(FundingError::InvalidAmount);
    }
    let inserted = sqlx::query(
        "INSERT INTO factory_work_item_funding \
         (org_id, factory_project_id, work_item_id, limit_microusd) \
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(org_id)
    .bind(factory_project_id)
    .bind(work_item_id)
    .bind(limit_microusd)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if inserted == 1 {
        return Ok(());
    }
    let stored: Option<i64> = sqlx::query_scalar(
        "SELECT limit_microusd FROM factory_work_item_funding \
         WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3 FOR UPDATE",
    )
    .bind(org_id)
    .bind(factory_project_id)
    .bind(work_item_id)
    .fetch_optional(&mut **tx)
    .await?;
    if stored == Some(limit_microusd) {
        Ok(())
    } else {
        Err(FundingError::PolicyConflict)
    }
}

pub async fn follow_work_item_limit_in(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    factory_project_id: &str,
    work_item_id: &str,
    limit_microusd: i64,
) -> Result<(), FundingError> {
    validate_scope(org_id, factory_project_id, work_item_id)?;
    if limit_microusd < 0 {
        return Err(FundingError::InvalidAmount);
    }
    sqlx::query(
        "INSERT INTO factory_work_item_funding AS f \
         (org_id, factory_project_id, work_item_id, limit_microusd) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (org_id, factory_project_id, work_item_id) DO UPDATE \
         SET limit_microusd = GREATEST(EXCLUDED.limit_microusd, f.spent_microusd + f.reserved_microusd), \
         updated_at = clock_timestamp()",
    )
    .bind(org_id)
    .bind(factory_project_id)
    .bind(work_item_id)
    .bind(limit_microusd)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Reserves the first attempt's grant. Call this only with an explicit configured policy amount.
pub async fn reserve_initial_attempt(
    pool: &PgPool,
    identity: &AttemptIdentity,
    amount_microusd: i64,
) -> Result<RetryReservation, FundingError> {
    reserve_attempt(pool, identity, amount_microusd).await
}

/// Reserves a retry attempt's grant. The caller should compose `_in` with successor creation.
pub async fn reserve_retry(
    pool: &PgPool,
    identity: &AttemptIdentity,
    amount_microusd: i64,
) -> Result<RetryReservation, FundingError> {
    reserve_attempt(pool, identity, amount_microusd).await
}

async fn reserve_attempt(
    pool: &PgPool,
    identity: &AttemptIdentity,
    amount_microusd: i64,
) -> Result<RetryReservation, FundingError> {
    let mut tx = pool.begin().await?;
    let reservation = reserve_retry_in(&mut tx, identity, amount_microusd, None).await?;
    tx.commit().await?;
    Ok(reservation)
}

pub async fn reserve_retry_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    amount_microusd: i64,
    project_limit_microusd: Option<i64>,
) -> Result<RetryReservation, FundingError> {
    identity.validate()?;
    if amount_microusd <= 0 {
        return Err(FundingError::InvalidAmount);
    }
    assert_current_attempt(tx, identity).await?;
    if let Some(existing) = read_reservation(tx, identity, true).await? {
        if existing.identity == *identity
            && existing.granted_microusd == amount_microusd
            && existing.status == ReservationStatus::Reserved
        {
            return Ok(existing);
        }
        return Err(FundingError::ReservationConflict);
    }
    let changed = sqlx::query(
        "UPDATE factory_work_item_funding SET reserved_microusd = reserved_microusd + $4, \
         updated_at = clock_timestamp() WHERE org_id = $1 AND factory_project_id = $2 \
         AND work_item_id = $3 AND limit_microusd - spent_microusd - reserved_microusd >= $4",
    )
    .bind(&identity.org_id)
    .bind(&identity.factory_project_id)
    .bind(&identity.work_item_id)
    .bind(amount_microusd)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed == 0 {
        let present: Option<i64> = sqlx::query_scalar(
            "SELECT limit_microusd - spent_microusd - reserved_microusd \
             FROM factory_work_item_funding WHERE org_id = $1 \
             AND factory_project_id = $2 AND work_item_id = $3 FOR UPDATE",
        )
        .bind(&identity.org_id)
        .bind(&identity.factory_project_id)
        .bind(&identity.work_item_id)
        .fetch_optional(&mut **tx)
        .await?;
        return match present {
            Some(available) => Err(FundingError::InsufficientFunds {
                available_microusd: available,
                requested_microusd: amount_microusd,
            }),
            None => Err(FundingError::MissingPolicy),
        };
    }
    if let Some(limit_microusd) = project_limit_microusd {
        check_project_limit(tx, identity, amount_microusd, limit_microusd).await?;
    }
    sqlx::query(
        "INSERT INTO factory_work_item_funding_reservations \
         (pending_start_id, org_id, factory_project_id, work_item_id, work_item_generation, \
          attempt_ordinal, parent, lease_owner, claim_generation, granted_microusd, remaining_microusd) \
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10)",
    )
    .bind(&identity.pending_start_id)
    .bind(&identity.org_id)
    .bind(&identity.factory_project_id)
    .bind(&identity.work_item_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(&identity.parent)
    .bind(&identity.lease_owner)
    .bind(identity.claim_generation)
    .bind(amount_microusd)
    .execute(&mut **tx)
    .await?;
    read_reservation(tx, identity, true)
        .await?
        .ok_or(FundingError::MissingReservation)
}

async fn check_project_limit(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    amount_microusd: i64,
    limit_microusd: i64,
) -> Result<(), FundingError> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended(\
         'factory_project_funding:' || jsonb_build_array($1::text, $2::text)::text, 0))",
    )
    .bind(&identity.org_id)
    .bind(&identity.factory_project_id)
    .execute(&mut **tx)
    .await?;
    let committed: i64 = sqlx::query_scalar(
        "SELECT SUM(spent_microusd + reserved_microusd)::bigint FROM factory_work_item_funding \
         WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(&identity.org_id)
    .bind(&identity.factory_project_id)
    .fetch_one(&mut **tx)
    .await?;
    if committed > limit_microusd {
        let before = committed - amount_microusd;
        return Err(FundingError::ProjectLimitReached {
            available_microusd: (limit_microusd - before).max(0),
            requested_microusd: amount_microusd,
        });
    }
    Ok(())
}

pub async fn lock_retry_reservation(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
) -> Result<Option<RetryReservation>, FundingError> {
    identity.validate()?;
    assert_current_attempt(tx, identity).await?;
    let found = read_reservation(tx, identity, true).await?;
    if let Some(reservation) = &found
        && reservation.identity != *identity
    {
        return Err(FundingError::ReservationConflict);
    }
    Ok(found)
}

pub async fn reserve_call(
    pool: &PgPool,
    identity: &AttemptIdentity,
    call_number: i64,
    max_microusd: i64,
    provider: &str,
    model: &str,
    scope: &str,
) -> Result<CallTicket, FundingError> {
    let mut tx = pool.begin().await?;
    let ticket = reserve_call_in(
        &mut tx,
        identity,
        call_number,
        max_microusd,
        provider,
        model,
        scope,
    )
    .await?;
    tx.commit().await?;
    Ok(ticket)
}

pub async fn reserve_next_call(
    pool: &PgPool,
    identity: &AttemptIdentity,
    max_microusd: i64,
    provider: &str,
    model: &str,
    scope: &str,
) -> Result<CallTicket, FundingError> {
    let mut tx = pool.begin().await?;
    let ticket =
        reserve_next_call_in(&mut tx, identity, max_microusd, provider, model, scope).await?;
    tx.commit().await?;
    Ok(ticket)
}

pub async fn adopt_current_retry(
    pool: &PgPool,
    identity: &AttemptIdentity,
) -> Result<RetryReservation, FundingError> {
    let mut tx = pool.begin().await?;
    let reservation = adopt_current_retry_in(&mut tx, identity).await?;
    tx.commit().await?;
    Ok(reservation)
}

pub async fn adopt_current_retry_in(
    tx: &mut Transaction<'_, Postgres>,
    current: &AttemptIdentity,
) -> Result<RetryReservation, FundingError> {
    current.validate()?;
    assert_current_attempt(tx, current).await?;
    let reservation = sqlx::query(
        "SELECT lease_owner, claim_generation, parent FROM factory_work_item_funding_reservations \
         WHERE pending_start_id = $1::uuid AND org_id = $2 AND factory_project_id = $3 \
         AND work_item_id = $4 AND work_item_generation = $5 AND attempt_ordinal = $6 \
         AND status = 'reserved' FOR UPDATE",
    )
    .bind(&current.pending_start_id)
    .bind(&current.org_id)
    .bind(&current.factory_project_id)
    .bind(&current.work_item_id)
    .bind(current.work_item_generation)
    .bind(current.attempt_ordinal)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = reservation else {
        return Err(FundingError::MissingReservation);
    };
    let owner: String = row.try_get("lease_owner")?;
    let claim: i64 = row.try_get("claim_generation")?;
    let parent: Option<String> = row.try_get("parent")?;
    if owner == current.lease_owner && claim == current.claim_generation {
        return read_reservation(tx, current, true)
            .await?
            .ok_or(FundingError::MissingReservation);
    }
    if claim >= current.claim_generation || parent != current.parent {
        return Err(FundingError::ReservationConflict);
    }
    let changed = sqlx::query(
        "UPDATE factory_work_item_funding_reservations SET lease_owner = $7, \
         claim_generation = $8, updated_at = clock_timestamp() \
         WHERE pending_start_id = $1::uuid AND org_id = $2 AND factory_project_id = $3 \
         AND work_item_id = $4 AND work_item_generation = $5 AND attempt_ordinal = $6 \
         AND lease_owner = $9 AND claim_generation = $10 AND status = 'reserved'",
    )
    .bind(&current.pending_start_id)
    .bind(&current.org_id)
    .bind(&current.factory_project_id)
    .bind(&current.work_item_id)
    .bind(current.work_item_generation)
    .bind(current.attempt_ordinal)
    .bind(&current.lease_owner)
    .bind(current.claim_generation)
    .bind(owner.clone())
    .bind(claim)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed != 1 {
        return Err(FundingError::ReservationConflict);
    }
    read_reservation(tx, current, true)
        .await?
        .ok_or(FundingError::MissingReservation)
}

/// Funds the attempt that now holds the start's lease and returns its identity.
/// `stored` is the start's lineage, `attempt_ordinal` the attempt the claim is
/// for. The same attempt keeps its grant. A later one is a retry: the earlier
/// grant ends, its unsettled calls stay reserved, and the retry gets a grant of
/// its own. The retry is a new generation once the earlier one has made a call,
/// so failures before any provider call do not use up `generation_cap`.
///
/// The start's row stays locked until `tx` ends, so two attempts never both
/// pass, and a worker of an earlier attempt can reserve no further call.
pub async fn fund_attempt_in(
    tx: &mut Transaction<'_, Postgres>,
    stored: &AttemptIdentity,
    attempt_ordinal: i64,
    generation_cap: u32,
    amount_microusd: i64,
    project_limit_microusd: Option<i64>,
) -> Result<AttemptIdentity, FundingError> {
    stored.validate()?;
    if attempt_ordinal < stored.attempt_ordinal {
        return Err(FundingError::LeaseConflict);
    }
    if attempt_ordinal == stored.attempt_ordinal {
        match adopt_current_retry_in(tx, stored).await {
            Err(FundingError::MissingReservation) => {
                reserve_retry_in(tx, stored, amount_microusd, project_limit_microusd).await?;
            }
            adopted => {
                adopted?;
            }
        }
        return Ok(stored.clone());
    }
    assert_current_attempt(tx, stored).await?;
    let called: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_work_item_funding_tickets \
         WHERE pending_start_id = $1::uuid AND work_item_generation = $2)",
    )
    .bind(&stored.pending_start_id)
    .bind(stored.work_item_generation)
    .fetch_one(&mut **tx)
    .await?;
    let work_item_generation = stored
        .work_item_generation
        .checked_add(i64::from(called))
        .filter(|generation| *generation <= i64::from(generation_cap))
        .ok_or(FundingError::GenerationCapReached {
            cap: generation_cap,
        })?;
    let retry = AttemptIdentity {
        work_item_generation,
        attempt_ordinal,
        ..stored.clone()
    };
    end_attempts_in(tx, &stored.pending_start_id).await?;
    sqlx::query(
        "UPDATE factory_pending_starts SET work_item_generation = $2, attempt_ordinal = $3, \
         updated_at = clock_timestamp() WHERE id = $1::uuid",
    )
    .bind(&retry.pending_start_id)
    .bind(retry.work_item_generation)
    .bind(retry.attempt_ordinal)
    .execute(&mut **tx)
    .await?;
    reserve_retry_in(tx, &retry, amount_microusd, project_limit_microusd).await?;
    Ok(retry)
}

pub async fn adopt_retry_in(
    tx: &mut Transaction<'_, Postgres>,
    previous: &AttemptIdentity,
    current: &AttemptIdentity,
) -> Result<RetryReservation, FundingError> {
    previous.validate()?;
    current.validate()?;
    if previous.pending_start_id != current.pending_start_id
        || previous.org_id != current.org_id
        || previous.factory_project_id != current.factory_project_id
        || previous.work_item_id != current.work_item_id
        || previous.work_item_generation != current.work_item_generation
        || previous.attempt_ordinal != current.attempt_ordinal
        || previous.parent != current.parent
        || previous.lease_owner == current.lease_owner
        || previous.claim_generation >= current.claim_generation
    {
        return Err(FundingError::ReservationConflict);
    }
    assert_current_attempt(tx, current).await?;
    let reservation = read_reservation(tx, previous, true)
        .await?
        .ok_or(FundingError::MissingReservation)?;
    if reservation.identity != *previous || reservation.status != ReservationStatus::Reserved {
        return Err(FundingError::ReservationConflict);
    }
    let changed = sqlx::query(
        "UPDATE factory_work_item_funding_reservations SET lease_owner = $4, \
         claim_generation = $5, updated_at = clock_timestamp() \
         WHERE pending_start_id = $1::uuid AND work_item_generation = $2 AND attempt_ordinal = $3 \
         AND lease_owner = $6 AND claim_generation = $7 AND org_id = $8 \
         AND factory_project_id = $9 AND work_item_id = $10 AND parent IS NOT DISTINCT FROM $11 \
         AND status = 'reserved'",
    )
    .bind(&current.pending_start_id)
    .bind(current.work_item_generation)
    .bind(current.attempt_ordinal)
    .bind(&current.lease_owner)
    .bind(current.claim_generation)
    .bind(&previous.lease_owner)
    .bind(previous.claim_generation)
    .bind(&current.org_id)
    .bind(&current.factory_project_id)
    .bind(&current.work_item_id)
    .bind(&current.parent)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed != 1 {
        return Err(FundingError::ReservationConflict);
    }
    read_reservation(tx, current, true)
        .await?
        .ok_or(FundingError::MissingReservation)
}

pub async fn reserve_call_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    call_number: i64,
    max_microusd: i64,
    provider: &str,
    model: &str,
    scope: &str,
) -> Result<CallTicket, FundingError> {
    reserve_call_number_in(
        tx,
        identity,
        Some(call_number),
        max_microusd,
        provider,
        model,
        scope,
    )
    .await
}

pub async fn reserve_next_call_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    max_microusd: i64,
    provider: &str,
    model: &str,
    scope: &str,
) -> Result<CallTicket, FundingError> {
    reserve_call_number_in(tx, identity, None, max_microusd, provider, model, scope).await
}

async fn reserve_call_number_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    call_number: Option<i64>,
    max_microusd: i64,
    provider: &str,
    model: &str,
    scope: &str,
) -> Result<CallTicket, FundingError> {
    identity.validate()?;
    if call_number.is_some_and(|number| number < 1 || number == i64::MAX)
        || max_microusd <= 0
        || !valid_text(provider, 128)
        || !valid_text(model, 256)
        || !valid_text(scope, 256)
    {
        return Err(FundingError::InvalidAmount);
    }
    assert_current_attempt(tx, identity).await?;
    let reservation = read_reservation(tx, identity, true)
        .await?
        .ok_or(FundingError::MissingReservation)?;
    if reservation.identity != *identity || reservation.status != ReservationStatus::Reserved {
        return Err(FundingError::ReservationConflict);
    }
    let call_number = if let Some(call_number) = call_number {
        if let Some(existing) = read_ticket_by_call(tx, identity, call_number, true).await? {
            if existing.identity == *identity
                && existing.reserved_microusd == max_microusd
                && existing.provider == provider
                && existing.model == model
                && existing.scope == scope
            {
                return Err(FundingError::CallAlreadyReserved {
                    ticket_id: existing.ticket_id,
                });
            }
            return Err(FundingError::TicketConflict);
        }
        if reservation.remaining_microusd < max_microusd {
            return Err(FundingError::AttemptAllowanceExceeded);
        }
        let changed = sqlx::query(
            "UPDATE factory_work_item_funding_reservations \
             SET remaining_microusd = remaining_microusd - $4, \
                 next_call_number = GREATEST(next_call_number, $5), updated_at = clock_timestamp() \
             WHERE pending_start_id = $1::uuid AND work_item_generation = $2 \
               AND attempt_ordinal = $3 AND status = 'reserved' AND remaining_microusd >= $4",
        )
        .bind(&identity.pending_start_id)
        .bind(identity.work_item_generation)
        .bind(identity.attempt_ordinal)
        .bind(max_microusd)
        .bind(call_number.saturating_add(1))
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if changed != 1 {
            return Err(FundingError::AttemptAllowanceExceeded);
        }
        call_number
    } else {
        sqlx::query_scalar(
            "UPDATE factory_work_item_funding_reservations r \
             SET remaining_microusd = r.remaining_microusd - $4, \
                 next_call_number = GREATEST(r.next_call_number, \
                     COALESCE((SELECT MAX(t.call_number) + 1 FROM factory_work_item_funding_tickets t \
                               WHERE t.pending_start_id = r.pending_start_id \
                                 AND t.work_item_generation = r.work_item_generation \
                                 AND t.attempt_ordinal = r.attempt_ordinal), 1)) + 1, \
                 updated_at = clock_timestamp() \
             WHERE r.pending_start_id = $1::uuid AND r.work_item_generation = $2 \
               AND r.attempt_ordinal = $3 AND r.status = 'reserved' \
               AND r.remaining_microusd >= $4 \
             RETURNING r.next_call_number - 1",
        )
        .bind(&identity.pending_start_id)
        .bind(identity.work_item_generation)
        .bind(identity.attempt_ordinal)
        .bind(max_microusd)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(FundingError::AttemptAllowanceExceeded)?
    };
    let ticket_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO factory_work_item_funding_tickets \
         (ticket_id, pending_start_id, org_id, factory_project_id, work_item_id, \
          work_item_generation, attempt_ordinal, parent, lease_owner, claim_generation, \
          call_number, provider, model, scope, reserved_microusd) \
         VALUES ($1::uuid, $2::uuid, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15)",
    )
    .bind(&ticket_id)
    .bind(&identity.pending_start_id)
    .bind(&identity.org_id)
    .bind(&identity.factory_project_id)
    .bind(&identity.work_item_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .bind(&identity.parent)
    .bind(&identity.lease_owner)
    .bind(identity.claim_generation)
    .bind(call_number)
    .bind(provider)
    .bind(model)
    .bind(scope)
    .bind(max_microusd)
    .execute(&mut **tx)
    .await?;
    read_ticket(tx, &ticket_id, true)
        .await?
        .ok_or(FundingError::TicketConflict)
}

pub async fn settle_call(
    pool: &PgPool,
    ticket_id: &str,
    actual_microusd: i64,
) -> Result<Settlement, FundingError> {
    let mut tx = pool.begin().await?;
    let settlement = settle_call_in(&mut tx, ticket_id, actual_microusd).await?;
    tx.commit().await?;
    Ok(settlement)
}

/// Settles a call whose charge follows from something other than its usage,
/// recording what.
pub async fn settle_call_because(
    pool: &PgPool,
    ticket_id: &str,
    actual_microusd: i64,
    reason: &str,
) -> Result<Settlement, FundingError> {
    let mut tx = pool.begin().await?;
    let settlement = settle_call_in(&mut tx, ticket_id, actual_microusd).await?;
    sqlx::query(
        "UPDATE factory_work_item_funding_tickets SET settled_reason = $2 \
         WHERE ticket_id = $1::uuid AND settled_reason IS NULL",
    )
    .bind(ticket_id)
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(settlement)
}

pub async fn settle_call_in(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: &str,
    actual_microusd: i64,
) -> Result<Settlement, FundingError> {
    settle_call_in_inner(tx, ticket_id, actual_microusd, None).await
}

pub async fn settle_call_in_for_attempt(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    ticket_id: &str,
    actual_microusd: i64,
) -> Result<Settlement, FundingError> {
    identity.validate()?;
    settle_call_in_inner(tx, ticket_id, actual_microusd, Some(identity)).await
}

async fn settle_call_in_inner(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: &str,
    actual_microusd: i64,
    expected_identity: Option<&AttemptIdentity>,
) -> Result<Settlement, FundingError> {
    if actual_microusd < 0 {
        return Err(FundingError::InvalidAmount);
    }
    let observed = read_ticket(tx, ticket_id, false)
        .await?
        .ok_or(FundingError::TicketConflict)?;
    let reservation = read_reservation(tx, &observed.identity, true)
        .await?
        .ok_or(FundingError::MissingReservation)?;
    let ticket = read_ticket(tx, ticket_id, true)
        .await?
        .ok_or(FundingError::TicketConflict)?;
    if expected_identity.is_some_and(|expected| expected != &ticket.identity) {
        return Err(FundingError::TicketConflict);
    }
    if !same_attempt_lineage(&reservation.identity, &ticket.identity) {
        return Err(FundingError::ReservationConflict);
    }
    if let Some(stored) = ticket.actual_microusd {
        if stored == actual_microusd {
            return Ok(Settlement {
                actual_microusd,
                refunded_microusd: ticket.reserved_microusd - actual_microusd,
            });
        }
        return Err(FundingError::SettlementConflict);
    }
    if !matches!(ticket.status, CallStatus::Held | CallStatus::Unknown)
        || actual_microusd > ticket.reserved_microusd
    {
        return Err(FundingError::SettlementConflict);
    }
    let refunded_microusd = ticket.reserved_microusd - actual_microusd;
    // While the attempt runs, the rest returns to its grant and stays reserved
    // on the work item. After it ended, the rest returns to the work item.
    let unreserved_microusd = if reservation.status == ReservationStatus::Reserved {
        let reservation_updated = sqlx::query(
            "UPDATE factory_work_item_funding_reservations \
             SET remaining_microusd = remaining_microusd + $4, updated_at = clock_timestamp() \
             WHERE pending_start_id = $1::uuid AND work_item_generation = $2 \
             AND attempt_ordinal = $3 AND status = 'reserved' \
             AND granted_microusd - remaining_microusd >= $4",
        )
        .bind(&ticket.identity.pending_start_id)
        .bind(ticket.identity.work_item_generation)
        .bind(ticket.identity.attempt_ordinal)
        .bind(refunded_microusd)
        .bind(&reservation.identity.lease_owner)
        .bind(reservation.identity.claim_generation)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if reservation_updated != 1 {
            return Err(FundingError::ReservationConflict);
        }
        actual_microusd
    } else {
        ticket.reserved_microusd
    };
    let changed = sqlx::query(
        "UPDATE factory_work_item_funding SET reserved_microusd = reserved_microusd - $4, \
         spent_microusd = spent_microusd + $5, updated_at = clock_timestamp() \
         WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3 \
         AND reserved_microusd >= $4 AND limit_microusd - spent_microusd >= $5",
    )
    .bind(&ticket.identity.org_id)
    .bind(&ticket.identity.factory_project_id)
    .bind(&ticket.identity.work_item_id)
    .bind(unreserved_microusd)
    .bind(actual_microusd)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed != 1 {
        return Err(FundingError::MissingPolicy);
    }
    let updated = sqlx::query(
        "UPDATE factory_work_item_funding_tickets SET status = 'settled', \
         actual_microusd = $2, updated_at = clock_timestamp() \
         WHERE ticket_id = $1::uuid AND actual_microusd IS NULL",
    )
    .bind(ticket_id)
    .bind(actual_microusd)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if updated != 1 {
        return Err(FundingError::SettlementConflict);
    }
    Ok(Settlement {
        actual_microusd,
        refunded_microusd: ticket.reserved_microusd - actual_microusd,
    })
}

pub async fn mark_unknown(pool: &PgPool, ticket_id: &str) -> Result<CallTicket, FundingError> {
    mark_unknown_with(pool, ticket_id, None).await
}

/// Like [`mark_unknown`], recording why the charge cannot be settled.
pub async fn mark_unknown_because(
    pool: &PgPool,
    ticket_id: &str,
    reason: &str,
) -> Result<CallTicket, FundingError> {
    mark_unknown_with(pool, ticket_id, Some(reason)).await
}

async fn mark_unknown_with(
    pool: &PgPool,
    ticket_id: &str,
    reason: Option<&str>,
) -> Result<CallTicket, FundingError> {
    let mut tx = pool.begin().await?;
    let ticket = mark_unknown_in(&mut tx, ticket_id, reason).await?;
    tx.commit().await?;
    Ok(ticket)
}

pub async fn mark_unknown_in(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: &str,
    reason: Option<&str>,
) -> Result<CallTicket, FundingError> {
    let ticket = read_ticket(tx, ticket_id, true)
        .await?
        .ok_or(FundingError::TicketConflict)?;
    if ticket.status == CallStatus::Settled {
        return Ok(ticket);
    }
    sqlx::query(
        "UPDATE factory_work_item_funding_tickets SET status = 'unknown', \
         unknown_reason = COALESCE($2, unknown_reason), \
         unknown_at = COALESCE(unknown_at, clock_timestamp()), \
         updated_at = clock_timestamp() WHERE ticket_id = $1::uuid AND status IN ('held', 'unknown')",
    )
    .bind(ticket_id)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    read_ticket(tx, ticket_id, false)
        .await?
        .ok_or(FundingError::TicketConflict)
}

pub(crate) async fn record_provider_requests(
    pool: &PgPool,
    ticket_id: &str,
    requests: &str,
    replace: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE factory_work_item_funding_tickets SET provider_requests = $2 \
         WHERE ticket_id = $1::uuid AND ($3 OR provider_requests IS NULL)",
    )
    .bind(ticket_id)
    .bind(requests)
    .bind(replace)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct UnpricedCall {
    pub ticket_id: String,
    pub provider_requests: Option<String>,
    pub reserved_microusd: i64,
    pub overdue: bool,
}

pub(crate) async fn claim_unpriced_calls(
    pool: &PgPool,
    limit: u16,
) -> Result<Vec<UnpricedCall>, sqlx::Error> {
    sqlx::query_as(
        "WITH due AS ( \
             SELECT ticket_id, COALESCE(unknown_at, updated_at) \
                 <= clock_timestamp() - interval '10 minutes' AS overdue \
             FROM factory_work_item_funding_tickets \
             WHERE status = 'unknown' \
             AND (provider_requests IS NOT NULL OR COALESCE(unknown_at, updated_at) \
                 <= clock_timestamp() - interval '10 minutes') \
             AND (cost_checked_at IS NULL \
                 OR cost_checked_at <= clock_timestamp() - interval '1 minute') \
             ORDER BY cost_checked_at NULLS FIRST, created_at LIMIT $1 FOR UPDATE SKIP LOCKED) \
         UPDATE factory_work_item_funding_tickets call SET cost_checked_at = clock_timestamp() \
         FROM due WHERE call.ticket_id = due.ticket_id \
         RETURNING call.ticket_id::text, call.provider_requests, call.reserved_microusd, due.overdue",
    )
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await
}

/// Marks up to `limit` tickets still `held` by a dead lease as `unknown`. The
/// reservation stays held: only the call's own late result or an operator can
/// settle it.
pub async fn hold_dead_lease_tickets(pool: &PgPool, limit: u16) -> Result<u64, FundingError> {
    // The locking CTE runs once. As an `IN` subquery it can be rescanned per
    // row, which skips past locked rows and ignores the limit.
    let marked = sqlx::query(&format!(
        "WITH dead AS ( \
             SELECT t.ticket_id FROM factory_work_item_funding_tickets t \
             WHERE t.status = 'held' AND NOT {LEASE_IS_LIVE} \
             ORDER BY t.created_at LIMIT $1 FOR UPDATE OF t SKIP LOCKED) \
         UPDATE factory_work_item_funding_tickets held SET status = 'unknown', \
         unknown_reason = 'the lease ended before the call was settled', \
         unknown_at = clock_timestamp(), \
         updated_at = clock_timestamp() \
         FROM dead WHERE held.ticket_id = dead.ticket_id AND held.status = 'held'"
    ))
    .bind(i64::from(limit))
    .execute(pool)
    .await?;
    Ok(marked.rows_affected())
}

/// Returns the unused grant of a pending start's attempts to their work item.
/// Call this in the transaction that ends the start, after that update. Held
/// and unknown calls keep their share reserved until each is settled.
/// Returns how many attempts were released; a repeat releases none.
pub async fn end_attempts_in(
    tx: &mut Transaction<'_, Postgres>,
    pending_start_id: &str,
) -> Result<u64, sqlx::Error> {
    // Dispatch can run on a schema that never had funding.
    let funded: bool = sqlx::query_scalar(
        "SELECT to_regclass('factory_work_item_funding_reservations') IS NOT NULL",
    )
    .fetch_one(&mut **tx)
    .await?;
    if !funded {
        return Ok(0);
    }
    let rows = sqlx::query(
        "SELECT org_id, factory_project_id, work_item_id, work_item_generation, attempt_ordinal, \
         remaining_microusd FROM factory_work_item_funding_reservations \
         WHERE pending_start_id = $1::uuid AND status = 'reserved' \
         ORDER BY work_item_generation, attempt_ordinal FOR UPDATE",
    )
    .bind(pending_start_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut ended = 0;
    for row in rows {
        sqlx::query(
            "UPDATE factory_work_item_funding_reservations SET status = 'released', \
             remaining_microusd = 0, updated_at = clock_timestamp() \
             WHERE pending_start_id = $1::uuid AND work_item_generation = $2 AND attempt_ordinal = $3",
        )
        .bind(pending_start_id)
        .bind(row.try_get::<i64, _>("work_item_generation")?)
        .bind(row.try_get::<i64, _>("attempt_ordinal")?)
        .execute(&mut **tx)
        .await?;
        let returned = sqlx::query(
            "UPDATE factory_work_item_funding SET reserved_microusd = reserved_microusd - $4, \
             updated_at = clock_timestamp() WHERE org_id = $1 AND factory_project_id = $2 \
             AND work_item_id = $3",
        )
        .bind(row.try_get::<String, _>("org_id")?)
        .bind(row.try_get::<String, _>("factory_project_id")?)
        .bind(row.try_get::<String, _>("work_item_id")?)
        .bind(row.try_get::<i64, _>("remaining_microusd")?)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if returned != 1 {
            return Err(sqlx::Error::Protocol(
                "attempt reservation has no work-item funding row".into(),
            ));
        }
        ended += 1;
    }
    Ok(ended)
}

/// Releases up to `limit` starts that ended without returning their grant, such
/// as those that ended before grants were returned at all.
pub async fn release_ended_attempts(pool: &PgPool, limit: u16) -> Result<u64, FundingError> {
    let starts: Vec<String> = sqlx::query_scalar(
        "SELECT p.id::text FROM factory_pending_starts p WHERE p.status IN ('sent', 'failed') \
         AND EXISTS (SELECT 1 FROM factory_work_item_funding_reservations r \
                     WHERE r.pending_start_id = p.id AND r.status = 'reserved') \
         ORDER BY p.id LIMIT $1",
    )
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await?;
    let mut released = 0;
    for start in starts {
        let mut tx = pool.begin().await?;
        released += end_attempts_in(&mut tx, &start).await?;
        tx.commit().await?;
    }
    Ok(released)
}

/// The oldest `limit` tickets whose charge is not settled.
pub async fn unsettled_tickets(
    pool: &PgPool,
    limit: u16,
) -> Result<Vec<UnsettledTicket>, FundingError> {
    Ok(sqlx::query_as(&format!(
        "SELECT t.ticket_id::text, t.org_id, t.factory_project_id, t.work_item_id, t.call_number, \
         t.provider, t.model, t.reserved_microusd, t.status, t.unknown_reason, \
         {LEASE_IS_LIVE} AS lease_live, t.created_at \
         FROM factory_work_item_funding_tickets t WHERE t.status IN ('held', 'unknown') \
         ORDER BY t.created_at, t.ticket_id LIMIT $1"
    ))
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await?)
}

/// The newest `limit` operator settlements whose true amount exceeded the
/// reservation, so the work item's recorded spend is too low by the difference.
pub async fn overruns(pool: &PgPool, limit: u16) -> Result<Vec<Overrun>, FundingError> {
    Ok(sqlx::query_as(
        "SELECT t.ticket_id::text, t.org_id, t.factory_project_id, t.work_item_id, \
         c.actual_microusd AS charged_microusd, c.true_microusd, c.actor, c.reason, c.created_at \
         FROM factory_work_item_funding_reconciliations c \
         JOIN factory_work_item_funding_tickets t USING (ticket_id) \
         WHERE c.true_microusd IS NOT NULL ORDER BY c.created_at DESC, t.ticket_id LIMIT $1",
    )
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await?)
}

/// Settles one ticket at an amount an operator established outside this
/// system, and appends who did it and why. A cost above the reservation is
/// charged as the whole reservation with the cost in `true_microusd`.
pub async fn reconcile_ticket(
    pool: &PgPool,
    ticket_id: &str,
    actual_microusd: i64,
    true_microusd: Option<i64>,
    actor: &str,
    reason: &str,
) -> Result<Reconciliation, FundingError> {
    if actual_microusd < 0 {
        return Err(FundingError::InvalidAmount);
    }
    if [actor, reason].iter().any(|text| {
        text.trim().is_empty()
            || text.len() > MAX_OPERATOR_TEXT_BYTES
            || text.chars().any(char::is_control)
    }) {
        return Err(FundingError::InvalidOperatorText);
    }
    if Uuid::parse_str(ticket_id).is_err() {
        return Err(FundingError::MissingTicket);
    }
    let mut tx = pool.begin().await?;
    let observed = read_ticket(&mut tx, ticket_id, false)
        .await?
        .ok_or(FundingError::MissingTicket)?;
    // Same lock order as `settle_call_in`: reservation, then ticket.
    read_reservation(&mut tx, &observed.identity, true)
        .await?
        .ok_or(FundingError::MissingReservation)?;
    let ticket = read_ticket(&mut tx, ticket_id, true)
        .await?
        .ok_or(FundingError::MissingTicket)?;
    if let Some(stored) = ticket.actual_microusd {
        let recorded: Option<i64> = sqlx::query_scalar(
            "SELECT true_microusd FROM factory_work_item_funding_reconciliations \
             WHERE ticket_id = $1::uuid",
        )
        .bind(ticket_id)
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
        if stored != actual_microusd || (true_microusd.is_some() && true_microusd != recorded) {
            return Err(FundingError::SettlementConflict);
        }
        return Ok(Reconciliation {
            settlement: Settlement {
                actual_microusd,
                refunded_microusd: ticket.reserved_microusd - actual_microusd,
            },
            already_settled: true,
        });
    }
    if actual_microusd > ticket.reserved_microusd {
        return Err(FundingError::ChargeAboveReservation {
            actual_microusd,
            reserved_microusd: ticket.reserved_microusd,
        });
    }
    if true_microusd.is_some_and(|cost| {
        cost <= ticket.reserved_microusd || actual_microusd != ticket.reserved_microusd
    }) {
        return Err(FundingError::InvalidOverrun);
    }
    let lease_live: bool = sqlx::query_scalar(&format!(
        "SELECT {LEASE_IS_LIVE} FROM factory_work_item_funding_tickets t WHERE t.ticket_id = $1::uuid"
    ))
    .bind(ticket_id)
    .fetch_one(&mut *tx)
    .await?;
    if ticket.status == CallStatus::Held && lease_live {
        return Err(FundingError::CallInProgress);
    }
    let settlement = settle_call_in(&mut tx, ticket_id, actual_microusd).await?;
    sqlx::query(
        "INSERT INTO factory_work_item_funding_reconciliations \
         (ticket_id, reserved_microusd, actual_microusd, previous_status, actor, reason, true_microusd) \
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7)",
    )
    .bind(ticket_id)
    .bind(ticket.reserved_microusd)
    .bind(actual_microusd)
    .bind(if ticket.status == CallStatus::Held { "held" } else { "unknown" })
    .bind(actor)
    .bind(reason)
    .bind(true_microusd)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Reconciliation {
        settlement,
        already_settled: false,
    })
}

pub async fn release_retry(
    pool: &PgPool,
    identity: &AttemptIdentity,
) -> Result<RetryReservation, FundingError> {
    let mut tx = pool.begin().await?;
    let reservation = release_retry_in(&mut tx, identity).await?;
    tx.commit().await?;
    Ok(reservation)
}

pub async fn release_retry_in(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
) -> Result<RetryReservation, FundingError> {
    identity.validate()?;
    assert_current_attempt(tx, identity).await?;
    let mut reservation = read_reservation(tx, identity, true)
        .await?
        .ok_or(FundingError::MissingReservation)?;
    if !same_attempt_lineage(&reservation.identity, identity) {
        return Err(FundingError::ReservationConflict);
    }
    if reservation.status == ReservationStatus::Released {
        return Ok(reservation);
    }
    let unresolved: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_work_item_funding_tickets \
         WHERE pending_start_id = $1::uuid AND work_item_generation = $2 AND attempt_ordinal = $3 \
         AND status IN ('held', 'unknown'))",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .fetch_one(&mut **tx)
    .await?;
    if unresolved {
        return Err(FundingError::UnresolvedCalls);
    }
    if reservation.remaining_microusd > 0 {
        let released = sqlx::query(
            "UPDATE factory_work_item_funding SET reserved_microusd = reserved_microusd - $4, \
             updated_at = clock_timestamp() WHERE org_id = $1 AND factory_project_id = $2 \
             AND work_item_id = $3 AND reserved_microusd >= $4",
        )
        .bind(&identity.org_id)
        .bind(&identity.factory_project_id)
        .bind(&identity.work_item_id)
        .bind(reservation.remaining_microusd)
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if released != 1 {
            return Err(FundingError::MissingPolicy);
        }
    }
    sqlx::query(
        "UPDATE factory_work_item_funding_reservations SET status = 'released', \
         remaining_microusd = 0, updated_at = clock_timestamp() \
         WHERE pending_start_id = $1::uuid AND work_item_generation = $2 AND attempt_ordinal = $3",
    )
    .bind(&identity.pending_start_id)
    .bind(identity.work_item_generation)
    .bind(identity.attempt_ordinal)
    .execute(&mut **tx)
    .await?;
    reservation.status = ReservationStatus::Released;
    reservation.remaining_microusd = 0;
    Ok(reservation)
}

async fn assert_current_attempt(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
) -> Result<(), FundingError> {
    let row = sqlx::query(
        "SELECT p.org_id, p.factory_project_id, p.binding_id, p.work_item_generation, \
         p.observed_parent, p.attempt_ordinal, b.org_id AS binding_org_id, \
         b.factory_project_id AS binding_project_id, b.work_item_id \
         FROM factory_pending_starts p \
         JOIN factory_run_bindings b ON b.id::text = p.binding_id \
         WHERE p.id = $1::uuid AND p.status = 'leased' AND p.lease_owner = $2 \
         AND p.claim_generation = $3 AND p.lease_expires_at > clock_timestamp() \
         AND b.status = 'active' FOR UPDATE OF p",
    )
    .bind(&identity.pending_start_id)
    .bind(&identity.lease_owner)
    .bind(identity.claim_generation)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Err(FundingError::LeaseConflict);
    };
    let org_id: String = row.try_get("org_id")?;
    let factory_project_id: String = row.try_get("factory_project_id")?;
    let binding_org_id: String = row.try_get("binding_org_id")?;
    let binding_project_id: String = row.try_get("binding_project_id")?;
    let work_item_id: String = row.try_get("work_item_id")?;
    let work_item_generation: i64 = row.try_get("work_item_generation")?;
    let observed_parent: Option<String> = row.try_get("observed_parent")?;
    let attempt_ordinal: Option<i64> = row.try_get("attempt_ordinal")?;
    if org_id != identity.org_id
        || factory_project_id != identity.factory_project_id
        || binding_org_id != identity.org_id
        || binding_project_id != identity.factory_project_id
        || work_item_id != identity.work_item_id
        || work_item_generation != identity.work_item_generation
        || observed_parent.as_deref() != identity.parent.as_deref()
        || attempt_ordinal != Some(identity.attempt_ordinal)
    {
        return Err(FundingError::LeaseConflict);
    }
    Ok(())
}

async fn read_reservation(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    lock: bool,
) -> Result<Option<RetryReservation>, FundingError> {
    let sql = if lock {
        "SELECT pending_start_id::text, org_id, factory_project_id, work_item_id, \
         work_item_generation, attempt_ordinal, parent, lease_owner, claim_generation, \
         granted_microusd, remaining_microusd, status FROM factory_work_item_funding_reservations \
         WHERE pending_start_id = $1::uuid AND work_item_generation = $2 AND attempt_ordinal = $3 FOR UPDATE"
    } else {
        "SELECT pending_start_id::text, org_id, factory_project_id, work_item_id, \
         work_item_generation, attempt_ordinal, parent, lease_owner, claim_generation, \
         granted_microusd, remaining_microusd, status FROM factory_work_item_funding_reservations \
         WHERE pending_start_id = $1::uuid AND work_item_generation = $2 AND attempt_ordinal = $3"
    };
    let row = sqlx::query(sql)
        .bind(&identity.pending_start_id)
        .bind(identity.work_item_generation)
        .bind(identity.attempt_ordinal)
        .fetch_optional(&mut **tx)
        .await?;
    row.map(reservation_from_row)
        .transpose()
        .map_err(Into::into)
}

async fn read_ticket_by_call(
    tx: &mut Transaction<'_, Postgres>,
    identity: &AttemptIdentity,
    call_number: i64,
    lock: bool,
) -> Result<Option<CallTicket>, FundingError> {
    let sql = if lock {
        "SELECT ticket_id::text, pending_start_id::text, org_id, factory_project_id, work_item_id, \
         work_item_generation, attempt_ordinal, parent, lease_owner, claim_generation, call_number, \
         provider, model, scope, reserved_microusd, actual_microusd, status \
         FROM factory_work_item_funding_tickets WHERE pending_start_id = $1::uuid \
         AND work_item_generation = $2 AND attempt_ordinal = $3 AND call_number = $4 FOR UPDATE"
    } else {
        "SELECT ticket_id::text, pending_start_id::text, org_id, factory_project_id, work_item_id, \
         work_item_generation, attempt_ordinal, parent, lease_owner, claim_generation, call_number, \
         provider, model, scope, reserved_microusd, actual_microusd, status \
         FROM factory_work_item_funding_tickets WHERE pending_start_id = $1::uuid \
         AND work_item_generation = $2 AND attempt_ordinal = $3 AND call_number = $4"
    };
    let row = sqlx::query(sql)
        .bind(&identity.pending_start_id)
        .bind(identity.work_item_generation)
        .bind(identity.attempt_ordinal)
        .bind(call_number)
        .fetch_optional(&mut **tx)
        .await?;
    row.map(ticket_from_row).transpose().map_err(Into::into)
}

async fn read_ticket(
    tx: &mut Transaction<'_, Postgres>,
    ticket_id: &str,
    lock: bool,
) -> Result<Option<CallTicket>, FundingError> {
    let sql = if lock {
        "SELECT ticket_id::text, pending_start_id::text, org_id, factory_project_id, work_item_id, \
         work_item_generation, attempt_ordinal, parent, lease_owner, claim_generation, call_number, \
         provider, model, scope, reserved_microusd, actual_microusd, status \
         FROM factory_work_item_funding_tickets WHERE ticket_id = $1::uuid FOR UPDATE"
    } else {
        "SELECT ticket_id::text, pending_start_id::text, org_id, factory_project_id, work_item_id, \
         work_item_generation, attempt_ordinal, parent, lease_owner, claim_generation, call_number, \
         provider, model, scope, reserved_microusd, actual_microusd, status \
         FROM factory_work_item_funding_tickets WHERE ticket_id = $1::uuid"
    };
    let row = sqlx::query(sql)
        .bind(ticket_id)
        .fetch_optional(&mut **tx)
        .await?;
    row.map(ticket_from_row).transpose().map_err(Into::into)
}

fn reservation_from_row(row: sqlx::postgres::PgRow) -> Result<RetryReservation, sqlx::Error> {
    let status: String = row.try_get("status")?;
    Ok(RetryReservation {
        identity: AttemptIdentity {
            pending_start_id: row.try_get("pending_start_id")?,
            org_id: row.try_get("org_id")?,
            factory_project_id: row.try_get("factory_project_id")?,
            work_item_id: row.try_get("work_item_id")?,
            work_item_generation: row.try_get("work_item_generation")?,
            attempt_ordinal: row.try_get("attempt_ordinal")?,
            parent: row.try_get("parent")?,
            lease_owner: row.try_get("lease_owner")?,
            claim_generation: row.try_get("claim_generation")?,
        },
        granted_microusd: row.try_get("granted_microusd")?,
        remaining_microusd: row.try_get("remaining_microusd")?,
        status: parse_reservation_status(&status),
    })
}

fn ticket_from_row(row: sqlx::postgres::PgRow) -> Result<CallTicket, sqlx::Error> {
    let status: String = row.try_get("status")?;
    Ok(CallTicket {
        ticket_id: row.try_get("ticket_id")?,
        identity: AttemptIdentity {
            pending_start_id: row.try_get("pending_start_id")?,
            org_id: row.try_get("org_id")?,
            factory_project_id: row.try_get("factory_project_id")?,
            work_item_id: row.try_get("work_item_id")?,
            work_item_generation: row.try_get("work_item_generation")?,
            attempt_ordinal: row.try_get("attempt_ordinal")?,
            parent: row.try_get("parent")?,
            lease_owner: row.try_get("lease_owner")?,
            claim_generation: row.try_get("claim_generation")?,
        },
        call_number: row.try_get("call_number")?,
        provider: row.try_get("provider")?,
        model: row.try_get("model")?,
        scope: row.try_get("scope")?,
        reserved_microusd: row.try_get("reserved_microusd")?,
        actual_microusd: row.try_get("actual_microusd")?,
        status: parse_call_status(&status),
    })
}

fn same_attempt_lineage(left: &AttemptIdentity, right: &AttemptIdentity) -> bool {
    left.pending_start_id == right.pending_start_id
        && left.org_id == right.org_id
        && left.factory_project_id == right.factory_project_id
        && left.work_item_id == right.work_item_id
        && left.work_item_generation == right.work_item_generation
        && left.attempt_ordinal == right.attempt_ordinal
        && left.parent == right.parent
}

fn parse_reservation_status(status: &str) -> ReservationStatus {
    match status {
        "released" => ReservationStatus::Released,
        _ => ReservationStatus::Reserved,
    }
}

fn parse_call_status(status: &str) -> CallStatus {
    match status {
        "unknown" => CallStatus::Unknown,
        "settled" => CallStatus::Settled,
        _ => CallStatus::Held,
    }
}

fn validate_scope(
    org_id: &str,
    factory_project_id: &str,
    work_item_id: &str,
) -> Result<(), FundingError> {
    if !valid_text(org_id, 256)
        || !valid_text(factory_project_id, 256)
        || !valid_text(work_item_id, 256)
    {
        return Err(FundingError::InvalidIdentity);
    }
    Ok(())
}
