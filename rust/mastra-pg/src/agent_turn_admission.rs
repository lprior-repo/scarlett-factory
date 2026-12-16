//! Agent-turn admission storage: one live execution slot per thread.
//!
//! A FIFO queue of turns admitted against a (resource_id, thread_id) pair.
//! `claim_next_turn` reserves the oldest nonterminal head under the thread row
//! lock; `begin_effect` fences a single effect start with generation + owner +
//! live DB-clock lease; `settle_admission_turn` writes the terminal receipt and
//! appends the transcript turn in one transaction. Expired reservations are
//! reclaimed by the next claim; expired effects convert inline to
//! `outcome_unknown`, which stays durable and blocked. No reconciliation API in
//! this slice: unknown stays unknown. Thread lifecycle triggers reject
//! resourceId transfer and delete while any nonterminal admission exists.
//! A successful resourceId transfer deletes every admission row for the
//! thread - terminal receipts included - so the new owner starts from an
//! empty queue and the sequence restarts at 1.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};

mod schema;
mod transitions;

pub use schema::ensure_admission_schema;

use crate::mastra_memory::{self, MemoryError, NewMessage};
use transitions::{FullRow, decode_full, redact};

pub const MAX_ACTIVE_DEPTH: i64 = 64;
pub const MAX_PAYLOAD_BYTES: usize = 65_536;
pub const MAX_RETRY_KEY_BYTES: usize = 256;
pub const MAX_OWNER_BYTES: usize = 128;
pub const MAX_DETAIL_BYTES: usize = 16_384;
pub const MIN_LEASE_MS: i64 = 1_000;
pub const MAX_LEASE_MS: i64 = 3_600_000;
pub const MAX_LIST_LIMIT: i64 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionState {
    Queued,
    Reserved,
    EffectStarted,
    Completed,
    KnownFailed,
    OutcomeUnknown,
}

impl AdmissionState {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Reserved => "reserved",
            Self::EffectStarted => "effect_started",
            Self::Completed => "completed",
            Self::KnownFailed => "known_failed",
            Self::OutcomeUnknown => "outcome_unknown",
        }
    }

    fn from_db(value: &str) -> Result<Self, QueueAdmissionError> {
        match value {
            "queued" => Ok(Self::Queued),
            "reserved" => Ok(Self::Reserved),
            "effect_started" => Ok(Self::EffectStarted),
            "completed" => Ok(Self::Completed),
            "known_failed" => Ok(Self::KnownFailed),
            "outcome_unknown" => Ok(Self::OutcomeUnknown),
            other => Err(QueueAdmissionError::InvalidState {
                found: other.to_owned(),
            }),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AdmissionRequest<'a> {
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub payload: Value,
    pub retry_key: Option<&'a str>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RedactedAdmission {
    pub admission_id: String,
    pub thread_id: String,
    pub resource_id: String,
    pub seq: i64,
    pub state: AdmissionState,
    pub generation: i64,
    pub retry_key: Option<String>,
    pub lease_expires_at: Option<i64>,
    pub effect_lease_expires_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub effect_started_at: Option<i64>,
    pub settled_at: Option<i64>,
    pub outcome_detail: Option<Value>,
}

#[derive(Clone, Debug)]
pub enum AdmissionReceipt {
    Admitted(RedactedAdmission),
    Replayed(RedactedAdmission),
}

#[derive(Clone, Debug)]
pub enum ClaimOutcome {
    Claimed(RedactedAdmission, bool),
    AlreadyReserved(RedactedAdmission),
    EffectInFlight(RedactedAdmission),
    Blocked(RedactedAdmission),
    NothingToClaim,
}

/// Opaque single-use effect fence. Private fields: the capability token and
/// payload never leak through Debug/Clone; use the accessors.
pub struct EffectPermission {
    thread_id: String,
    resource_id: String,
    admission_id: String,
    generation: i64,
    attempt_owner: String,
    effect_token: String,
    payload: Value,
    effect_started_at_ms: i64,
    effect_deadline_ms: i64,
}

impl EffectPermission {
    pub fn admission_id(&self) -> &str {
        &self.admission_id
    }
    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }
    pub fn resource_id(&self) -> &str {
        &self.resource_id
    }
    pub const fn generation(&self) -> i64 {
        self.generation
    }
    pub const fn effect_started_at_ms(&self) -> i64 {
        self.effect_started_at_ms
    }
    pub const fn effect_deadline_ms(&self) -> i64 {
        self.effect_deadline_ms
    }
    pub const fn payload(&self) -> &Value {
        &self.payload
    }
}

#[derive(Clone, Debug)]
pub enum SettlementOutcome {
    Completed { detail: Value },
    KnownFailed { detail: Value },
}

impl SettlementOutcome {
    const fn state(&self) -> AdmissionState {
        match self {
            Self::Completed { .. } => AdmissionState::Completed,
            Self::KnownFailed { .. } => AdmissionState::KnownFailed,
        }
    }

    const fn detail(&self) -> &Value {
        match self {
            Self::Completed { detail } => detail,
            Self::KnownFailed { detail } => detail,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SettlementReceipt {
    pub admission_id: String,
    pub state: AdmissionState,
    pub already_settled: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum QueueAdmissionError {
    #[error("thread not found")]
    ThreadNotFound,
    #[error("admission not found")]
    AdmissionNotFound,
    #[error("resource does not own this thread")]
    ResourceMismatch,
    #[error("admission sequence exhausted")]
    SequenceExhausted,
    #[error("admission queue full: {depth} of {capacity}")]
    QueueFull { capacity: i64, depth: i64 },
    #[error("retry key conflict with admission {admission_id}")]
    RetryKeyConflict { admission_id: String },
    #[error("admission not claimable in state {state:?}")]
    NotClaimed { state: AdmissionState },
    #[error("reservation lease expired; reclaim via claim_next_turn")]
    ReservationExpired,
    #[error("generation stale: expected {expected}, found {found}")]
    StaleGeneration { expected: i64, found: i64 },
    #[error("worker does not own this reservation")]
    OwnerMismatch,
    #[error("effect token mismatch")]
    EffectTokenMismatch,
    #[error("effect already started")]
    EffectAlreadyStarted,
    #[error("settlement differs from the committed receipt")]
    ConflictingSettlement,
    #[error("settlement stale: expected generation {expected}, found {found}")]
    StaleSettlement { expected: i64, found: i64 },
    #[error("owner invalid")]
    InvalidOwner,
    #[error("lease out of range")]
    InvalidLease,
    #[error("payload exceeds byte bound")]
    PayloadTooLarge,
    #[error("retry key exceeds byte bound")]
    RetryKeyTooLong,
    #[error("outcome detail exceeds byte bound")]
    DetailTooLarge,
    #[error("admission id invalid")]
    InvalidAdmissionId,
    #[error("seq must not be negative")]
    NegativeSeq,
    #[error("limit must be at least 1")]
    LimitTooSmall,
    #[error("limit out of range")]
    LimitTooLarge,
    #[error("invalid admission state {found:?}")]
    InvalidState { found: String },
    #[error("transcript append failed")]
    TranscriptAppend { source: MemoryError },
    #[error("admission JSON encode failed during {operation}")]
    JsonEncode {
        operation: &'static str,
        source: serde_json::Error,
    },
    #[error("admission storage query failed during {operation}")]
    Sql {
        operation: &'static str,
        source: sqlx::Error,
    },
}

fn sql_err(operation: &'static str) -> impl Fn(sqlx::Error) -> QueueAdmissionError {
    move |source| QueueAdmissionError::Sql { operation, source }
}

/// Maps a database CHECK violation on the bound constraints to the same typed
/// error the Rust precheck raises, so callers see one error class regardless
/// of which side of the bound caught the value (the jsonb column bound and
/// the serde_json text bound can diverge by the jsonb overhead).
fn bound_violation(source: &sqlx::Error) -> Option<QueueAdmissionError> {
    let sqlx::Error::Database(db) = source else {
        return None;
    };
    if db.code().as_deref() != Some("23514") {
        return None;
    }
    let message = db.message();
    if message.contains(schema::PAYLOAD_CHECK_CONSTRAINT) {
        return Some(QueueAdmissionError::PayloadTooLarge);
    }
    if message.contains(schema::DETAIL_CHECK_CONSTRAINT) {
        return Some(QueueAdmissionError::DetailTooLarge);
    }
    None
}

fn bound_or_sql(source: sqlx::Error, operation: &'static str) -> QueueAdmissionError {
    match bound_violation(&source) {
        Some(typed) => typed,
        None => QueueAdmissionError::Sql { operation, source },
    }
}

fn validate_owner(owner: &str) -> Result<(), QueueAdmissionError> {
    if owner.is_empty() || owner.len() > MAX_OWNER_BYTES {
        return Err(QueueAdmissionError::InvalidOwner);
    }
    Ok(())
}

fn validate_admission_id(admission_id: &str) -> Result<(), QueueAdmissionError> {
    if admission_id.is_empty() || admission_id.len() > MAX_OWNER_BYTES {
        return Err(QueueAdmissionError::InvalidAdmissionId);
    }
    Ok(())
}

fn validate_lease(lease_ms: i64) -> Result<(), QueueAdmissionError> {
    if !(MIN_LEASE_MS..=MAX_LEASE_MS).contains(&lease_ms) {
        return Err(QueueAdmissionError::InvalidLease);
    }
    Ok(())
}

fn validate_byte_bound(
    value: &str,
    max: usize,
    too_long: fn() -> QueueAdmissionError,
) -> Result<(), QueueAdmissionError> {
    if value.len() > max {
        return Err(too_long());
    }
    Ok(())
}

fn validate_json_bound(
    value: &Value,
    max: usize,
    too_large: fn() -> QueueAdmissionError,
) -> Result<(), QueueAdmissionError> {
    let encoded = serde_json::to_vec(value).map_err(|source| QueueAdmissionError::JsonEncode {
        operation: "json_bound_encode",
        source,
    })?;
    if encoded.len() > max {
        return Err(too_large());
    }
    Ok(())
}

async fn lock_thread_resource(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
) -> Result<String, QueueAdmissionError> {
    sqlx::query_scalar::<_, String>(transitions::LOCK_THREAD)
        .bind(thread_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(sql_err("lock_thread"))?
        .ok_or(QueueAdmissionError::ThreadNotFound)
}

/// Shared-lock sibling of [`lock_thread_resource`]: read surfaces hold this so
/// the resource check and the projection read one consistent snapshot while
/// writers serialize against them.
async fn lock_thread_resource_share(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
) -> Result<String, QueueAdmissionError> {
    sqlx::query_scalar::<_, String>(transitions::LOCK_THREAD_SHARE)
        .bind(thread_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(sql_err("lock_thread_share"))?
        .ok_or(QueueAdmissionError::ThreadNotFound)
}

fn check_resource(thread_resource: &str, requested: &str) -> Result<(), QueueAdmissionError> {
    if thread_resource != requested {
        return Err(QueueAdmissionError::ResourceMismatch);
    }
    Ok(())
}

async fn lock_admission_row(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
    admission_id: &str,
) -> Result<FullRow, QueueAdmissionError> {
    let row = sqlx::query(transitions::LOCK_ADMISSION)
        .bind(thread_id)
        .bind(admission_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(sql_err("lock_admission"))?
        .ok_or(QueueAdmissionError::AdmissionNotFound)?;
    decode_full(&row)
}

fn fence_settlement(
    full: &FullRow,
    permission: &EffectPermission,
) -> Result<(), QueueAdmissionError> {
    if full.generation != permission.generation {
        return Err(QueueAdmissionError::StaleSettlement {
            expected: permission.generation,
            found: full.generation,
        });
    }
    match &full.attempt_owner {
        Some(stored) if stored == &permission.attempt_owner => {}
        _ => return Err(QueueAdmissionError::OwnerMismatch),
    }
    match &full.effect_token {
        Some(token) if token == &permission.effect_token => {}
        _ => return Err(QueueAdmissionError::EffectTokenMismatch),
    }
    Ok(())
}

async fn current_ms(tx: &mut Transaction<'_, Postgres>) -> Result<i64, QueueAdmissionError> {
    sqlx::query_scalar(transitions::NOW_SCALAR)
        .fetch_one(&mut **tx)
        .await
        .map_err(sql_err("now"))
}

async fn reserve_head(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
    head: &FullRow,
    owner: &str,
    lease_ms: i64,
) -> Result<ClaimOutcome, QueueAdmissionError> {
    let reserved = sqlx::query(transitions::RESERVE_HEAD)
        .bind(thread_id)
        .bind(owner)
        .bind(lease_ms)
        .bind(&head.admission_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(sql_err("reserve_head"))?;
    match reserved.as_ref().map(decode_full).transpose()? {
        Some(updated) => Ok(ClaimOutcome::Claimed(redact(&updated), false)),
        None => Ok(ClaimOutcome::AlreadyReserved(redact(head))),
    }
}

async fn reclaim_expired(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
    head: &FullRow,
    owner: &str,
    lease_ms: i64,
) -> Result<ClaimOutcome, QueueAdmissionError> {
    let now = current_ms(tx).await?;
    let expired = head.lease_expires_at.is_some_and(|lease| lease <= now);
    if !expired {
        return Ok(ClaimOutcome::AlreadyReserved(redact(head)));
    }
    let reclaimed = sqlx::query(transitions::RECLAIM_RESERVED)
        .bind(thread_id)
        .bind(owner)
        .bind(lease_ms)
        .bind(&head.admission_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(sql_err("reclaim_reserved"))?;
    match reclaimed.as_ref().map(decode_full).transpose()? {
        Some(reclaimed) => Ok(ClaimOutcome::Claimed(redact(&reclaimed), true)),
        None => Ok(ClaimOutcome::AlreadyReserved(redact(head))),
    }
}

async fn convert_expired_effect(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
    head: &FullRow,
) -> Result<ClaimOutcome, QueueAdmissionError> {
    let now = current_ms(tx).await?;
    let expired = head
        .effect_lease_expires_at
        .is_some_and(|deadline| deadline <= now);
    if !expired {
        return Ok(ClaimOutcome::EffectInFlight(redact(head)));
    }
    let converted = sqlx::query(transitions::CONVERT_EXPIRED_EFFECT)
        .bind(thread_id)
        .bind(&head.admission_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(sql_err("convert_expired_effect"))?;
    match converted.as_ref().map(decode_full).transpose()? {
        Some(converted) => Ok(ClaimOutcome::Blocked(redact(&converted))),
        None => Ok(ClaimOutcome::EffectInFlight(redact(head))),
    }
}

async fn settle_effect_started(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
    full: &FullRow,
    permission: &EffectPermission,
    outcome: &SettlementOutcome,
    messages: &[NewMessage<'_>],
    prior: Option<&Value>,
) -> Result<SettlementReceipt, QueueAdmissionError> {
    let settled = sqlx::query(transitions::SETTLE_ADMISSION)
        .bind(thread_id)
        .bind(outcome.state().as_str())
        .bind(outcome.detail())
        .bind(permission.admission_id())
        .bind(&permission.effect_token)
        .bind(permission.generation())
        .bind(&permission.attempt_owner)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|source| bound_or_sql(source, "settle_admission"))?
        .as_ref()
        .map(decode_full)
        .transpose()?
        .ok_or(QueueAdmissionError::StaleSettlement {
            expected: permission.generation(),
            found: full.generation,
        })?;
    mastra_memory::append_turn_in(tx, messages, prior)
        .await
        .map_err(|source| QueueAdmissionError::TranscriptAppend { source })?;
    Ok(SettlementReceipt {
        admission_id: settled.admission_id,
        state: settled.state,
        already_settled: false,
    })
}

fn match_terminal_receipt(
    full: &FullRow,
    outcome: &SettlementOutcome,
) -> Result<SettlementReceipt, QueueAdmissionError> {
    let same_receipt =
        full.state == outcome.state() && full.outcome_detail.as_ref() == Some(outcome.detail());
    if same_receipt {
        return Ok(SettlementReceipt {
            admission_id: full.admission_id.clone(),
            state: full.state,
            already_settled: true,
        });
    }
    Err(QueueAdmissionError::ConflictingSettlement)
}

pub async fn admit_turn(
    pool: &PgPool,
    request: &AdmissionRequest<'_>,
) -> Result<AdmissionReceipt, QueueAdmissionError> {
    validate_json_bound(&request.payload, MAX_PAYLOAD_BYTES, || {
        QueueAdmissionError::PayloadTooLarge
    })?;
    if let Some(retry_key) = request.retry_key {
        validate_byte_bound(retry_key, MAX_RETRY_KEY_BYTES, || {
            QueueAdmissionError::RetryKeyTooLong
        })?;
    }
    let mut tx = pool.begin().await.map_err(sql_err("begin"))?;
    let thread_resource = lock_thread_resource(&mut tx, request.thread_id).await?;
    check_resource(&thread_resource, request.resource_id)?;
    if let Some(retry_key) = request.retry_key {
        // Payload equality is decided by jsonb in SQL, not by a Rust Map
        // comparison: jsonb equality normalizes key order and number form,
        // which the preserve_order serde map would not.
        let existing = sqlx::query(transitions::RETRY_LOOKUP)
            .bind(request.thread_id)
            .bind(retry_key)
            .bind(&request.payload)
            .fetch_optional(&mut *tx)
            .await
            .map_err(sql_err("retry_lookup"))?;
        if let Some(row) = existing {
            let full = decode_full(&row)?;
            let payload_matches: bool = row
                .try_get("payload_matches")
                .map_err(sql_err("retry_payload_match"))?;
            if payload_matches {
                tx.commit().await.map_err(sql_err("commit"))?;
                return Ok(AdmissionReceipt::Replayed(redact(&full)));
            }
            return Err(QueueAdmissionError::RetryKeyConflict {
                admission_id: full.admission_id,
            });
        }
    }
    let depth: i64 = sqlx::query_scalar(transitions::DEPTH_COUNT)
        .bind(request.thread_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(sql_err("depth_count"))?;
    if depth >= MAX_ACTIVE_DEPTH {
        return Err(QueueAdmissionError::QueueFull {
            capacity: MAX_ACTIVE_DEPTH,
            depth,
        });
    }
    let max_seq: i64 = sqlx::query_scalar(transitions::MAX_SEQ)
        .bind(request.thread_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(sql_err("max_seq"))?;
    let row = sqlx::query(transitions::INSERT_ADMISSION)
        .bind(request.thread_id)
        .bind(request.resource_id)
        .bind(
            max_seq
                .checked_add(1)
                .ok_or(QueueAdmissionError::SequenceExhausted)?,
        )
        .bind(&request.payload)
        .bind(request.retry_key)
        .fetch_one(&mut *tx)
        .await
        .map_err(|source| bound_or_sql(source, "insert_admission"))?;
    let full = decode_full(&row)?;
    tx.commit().await.map_err(sql_err("commit"))?;
    Ok(AdmissionReceipt::Admitted(redact(&full)))
}

pub async fn claim_next_turn(
    pool: &PgPool,
    resource_id: &str,
    thread_id: &str,
    owner: &str,
    lease_ms: i64,
) -> Result<ClaimOutcome, QueueAdmissionError> {
    validate_owner(owner)?;
    validate_lease(lease_ms)?;
    let mut tx = pool.begin().await.map_err(sql_err("begin"))?;
    let thread_resource = lock_thread_resource(&mut tx, thread_id).await?;
    check_resource(&thread_resource, resource_id)?;
    let head = sqlx::query(transitions::HEAD_ADMISSION)
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(sql_err("head_admission"))?;
    let Some(row) = head else {
        return Ok(ClaimOutcome::NothingToClaim);
    };
    let full = decode_full(&row)?;
    let result = match full.state {
        AdmissionState::Queued => reserve_head(&mut tx, thread_id, &full, owner, lease_ms).await?,
        AdmissionState::Reserved => {
            reclaim_expired(&mut tx, thread_id, &full, owner, lease_ms).await?
        }
        AdmissionState::EffectStarted => convert_expired_effect(&mut tx, thread_id, &full).await?,
        AdmissionState::OutcomeUnknown => ClaimOutcome::Blocked(redact(&full)),
        // HEAD_ADMISSION filters to the four claimable states; a terminal head
        // means the row diverged from that filter. Surface it as a typed error
        // instead of masking it as a generic block.
        AdmissionState::Completed | AdmissionState::KnownFailed => {
            return Err(QueueAdmissionError::NotClaimed { state: full.state });
        }
    };
    tx.commit().await.map_err(sql_err("commit_claim"))?;
    Ok(result)
}

pub async fn begin_effect(
    pool: &PgPool,
    resource_id: &str,
    thread_id: &str,
    admission_id: &str,
    expected_generation: i64,
    owner: &str,
    effect_lease_ms: i64,
) -> Result<EffectPermission, QueueAdmissionError> {
    validate_admission_id(admission_id)?;
    validate_owner(owner)?;
    validate_lease(effect_lease_ms)?;
    let mut tx = pool.begin().await.map_err(sql_err("begin"))?;
    let locked_thread = lock_thread_resource(&mut tx, thread_id).await?;
    check_resource(&locked_thread, resource_id)?;
    let full = lock_admission_row(&mut tx, thread_id, admission_id).await?;
    check_resource(&full.resource_id, resource_id)?;
    match full.state {
        AdmissionState::Reserved => {
            if full.generation != expected_generation {
                return Err(QueueAdmissionError::StaleGeneration {
                    expected: expected_generation,
                    found: full.generation,
                });
            }
            match &full.attempt_owner {
                Some(stored) if stored == owner => {}
                _ => return Err(QueueAdmissionError::OwnerMismatch),
            }
            let marked = sqlx::query(transitions::MARKER_EFFECT)
                .bind(thread_id)
                .bind(effect_lease_ms)
                .bind(admission_id)
                .bind(expected_generation)
                .bind(owner)
                .fetch_optional(&mut *tx)
                .await
                .map_err(sql_err("marker_effect"))?
                .as_ref()
                .map(decode_full)
                .transpose()?
                .ok_or(QueueAdmissionError::ReservationExpired)?;
            let permission = EffectPermission {
                thread_id: marked.thread_id,
                resource_id: marked.resource_id,
                admission_id: marked.admission_id,
                generation: marked.generation,
                attempt_owner: owner.to_owned(),
                effect_token: marked
                    .effect_token
                    .ok_or(QueueAdmissionError::EffectTokenMismatch)?,
                payload: marked.payload,
                effect_started_at_ms: marked
                    .effect_started_at
                    .ok_or(QueueAdmissionError::EffectTokenMismatch)?,
                effect_deadline_ms: marked
                    .effect_lease_expires_at
                    .ok_or(QueueAdmissionError::EffectTokenMismatch)?,
            };
            tx.commit().await.map_err(sql_err("commit"))?;
            Ok(permission)
        }
        AdmissionState::EffectStarted => Err(QueueAdmissionError::EffectAlreadyStarted),
        other => Err(QueueAdmissionError::NotClaimed { state: other }),
    }
}

pub async fn settle_admission_turn(
    pool: &PgPool,
    resource_id: &str,
    thread_id: &str,
    permission: &EffectPermission,
    outcome: &SettlementOutcome,
    messages: &[NewMessage<'_>],
    prior: Option<&Value>,
) -> Result<SettlementReceipt, QueueAdmissionError> {
    validate_json_bound(outcome.detail(), MAX_DETAIL_BYTES, || {
        QueueAdmissionError::DetailTooLarge
    })?;
    if permission.thread_id() != thread_id || permission.resource_id() != resource_id {
        return Err(QueueAdmissionError::AdmissionNotFound);
    }
    if messages
        .iter()
        .any(|message| message.thread_id != thread_id || message.resource_id != resource_id)
    {
        return Err(QueueAdmissionError::TranscriptAppend {
            source: MemoryError::MessageScope,
        });
    }
    let mut tx = pool.begin().await.map_err(sql_err("begin"))?;
    let locked_thread = lock_thread_resource(&mut tx, thread_id).await?;
    check_resource(&locked_thread, resource_id)?;
    let full = lock_admission_row(&mut tx, thread_id, permission.admission_id()).await?;
    check_resource(&full.resource_id, resource_id)?;
    fence_settlement(&full, permission)?;
    let receipt = match full.state {
        AdmissionState::EffectStarted => {
            let receipt = settle_effect_started(
                &mut tx, thread_id, &full, permission, outcome, messages, prior,
            )
            .await?;
            tx.commit().await.map_err(sql_err("commit"))?;
            receipt
        }
        AdmissionState::Completed | AdmissionState::KnownFailed => {
            match_terminal_receipt(&full, outcome)?
        }
        other => return Err(QueueAdmissionError::NotClaimed { state: other }),
    };
    Ok(receipt)
}

pub async fn read_admission(
    pool: &PgPool,
    resource_id: &str,
    thread_id: &str,
    admission_id: &str,
) -> Result<Option<RedactedAdmission>, QueueAdmissionError> {
    validate_admission_id(admission_id)?;
    let mut tx = pool.begin().await.map_err(sql_err("begin"))?;
    // FOR SHARE on both rows keeps the resource check and the projection on
    // one consistent snapshot: writers serialize against these readers and
    // readers never take exclusive locks they do not need.
    let locked_thread = lock_thread_resource_share(&mut tx, thread_id).await?;
    check_resource(&locked_thread, resource_id)?;
    let row = sqlx::query(transitions::LOCK_ADMISSION_SHARE)
        .bind(thread_id)
        .bind(admission_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(sql_err("read_admission"))?;
    tx.commit().await.map_err(sql_err("commit"))?;
    row.as_ref().map(transitions::decode_projection).transpose()
}

pub async fn list_thread_admissions(
    pool: &PgPool,
    resource_id: &str,
    thread_id: &str,
    after_seq: i64,
    limit: i64,
) -> Result<Vec<RedactedAdmission>, QueueAdmissionError> {
    if after_seq < 0 {
        return Err(QueueAdmissionError::NegativeSeq);
    }
    if limit < 1 {
        return Err(QueueAdmissionError::LimitTooSmall);
    }
    if limit > MAX_LIST_LIMIT {
        return Err(QueueAdmissionError::LimitTooLarge);
    }
    let mut tx = pool.begin().await.map_err(sql_err("begin"))?;
    let locked_thread = lock_thread_resource_share(&mut tx, thread_id).await?;
    check_resource(&locked_thread, resource_id)?;
    let rows = sqlx::query(transitions::LIST_ADMISSIONS)
        .bind(thread_id)
        .bind(after_seq)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await
        .map_err(sql_err("list_admissions"))?;
    tx.commit().await.map_err(sql_err("commit"))?;
    rows.iter().map(transitions::decode_projection).collect()
}

pub async fn thread_admission_depth(
    pool: &PgPool,
    resource_id: &str,
    thread_id: &str,
) -> Result<i64, QueueAdmissionError> {
    let mut tx = pool.begin().await.map_err(sql_err("begin"))?;
    let locked_thread = lock_thread_resource_share(&mut tx, thread_id).await?;
    check_resource(&locked_thread, resource_id)?;
    let depth: i64 = sqlx::query_scalar(transitions::DEPTH_COUNT)
        .bind(thread_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(sql_err("depth_count"))?;
    tx.commit().await.map_err(sql_err("commit"))?;
    Ok(depth)
}
