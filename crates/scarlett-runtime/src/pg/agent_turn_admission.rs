//! Agent-turn admission storage: one live execution slot per thread.
//!
//! A FIFO queue of turns admitted against a (resource_id, thread_id) pair.
//! `claim_next_turn` reserves the oldest nonterminal head under the thread row
//! lock; `begin_effect` fences a single effect start with generation + owner +
//! live DB-clock lease; `settle_admission_turn` fences the live effect deadline
//! at the database clock, writes the terminal receipt with a paired-transcript
//! fingerprint, and appends the exact user/assistant pair (`Completed`) or
//! nothing (`KnownFailed`) in one transaction. An expired effect refuses a new
//! settlement; the next claim converts it inline to `outcome_unknown`, which
//! stays durable and blocked. No reconciliation API in this slice: unknown
//! stays unknown. A settlement commit whose acknowledgement is lost surfaces as
//! `LostAck`: commit not confirmed, not commit failed. Thread lifecycle
//! triggers reject resourceId transfer and delete while any nonterminal
//! admission exists.
//! A successful resourceId transfer deletes every admission row for the
//! thread - terminal receipts included - so the new owner starts from an
//! empty queue and the sequence restarts at 1.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Row, Transaction, pool::PoolConnection};

mod schema;
mod transitions;

pub use schema::ensure_admission_schema;

use crate::pg::scarlett_memory::{MemoryError, NewMessage};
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
/// payload never leak through Debug; Clone duplicates the token in process
/// memory for callers that must hold a second settle reference (e.g. a
/// transport-abort retry), so clone only where justified. Use the accessors.
#[derive(Clone)]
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

/// The terminal outcome of one effect plus the transcript rows it must land
/// with. `Completed` carries the exact user/assistant pair and requires
/// explicit UTC millisecond timestamps with the user row strictly before the
/// assistant row; `KnownFailed` records an authoritative failure and appends
/// no transcript row. Transport ambiguity, unconfirmed responses, and storage
/// errors are not `KnownFailed`.
#[derive(Clone, Debug)]
pub enum Settlement<'a> {
    Completed {
        detail: Value,
        user: NewMessage<'a>,
        assistant: NewMessage<'a>,
    },
    KnownFailed {
        detail: Value,
    },
}

impl Settlement<'_> {
    const fn state(&self) -> AdmissionState {
        match self {
            Self::Completed { .. } => AdmissionState::Completed,
            Self::KnownFailed { .. } => AdmissionState::KnownFailed,
        }
    }

    const fn detail(&self) -> &Value {
        match self {
            Self::Completed { detail, .. } => detail,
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
    #[error("effect deadline expired; claim converts the head to outcome_unknown")]
    EffectExpired,
    /// Commit acknowledgement was lost after the COMMIT was sent. The server
    /// may or may not have committed: at this layer a proven abort is not
    /// distinguishable from a committed-but-unacked transport failure, so
    /// every commit-send failure is reported as a conservative "commit
    /// unconfirmed". Retry settle_admission_turn with the same permission:
    /// a rolled-back attempt settles for real, a committed attempt replays
    /// from the durable receipt and the paired transcript.
    #[error("settlement commit not confirmed for admission {admission_id}")]
    LostAck {
        admission_id: String,
        source: sqlx::Error,
    },
    #[error("effect_started admission missing its effect deadline")]
    MissingEffectDeadline,
    #[error("completed settlement requires exactly one user and one assistant row")]
    InvalidPair,
    #[error("completed settlement pair ids must be nonempty, distinct, and bounded")]
    PairIdConflict,
    #[error("completed settlement rows require explicit UTC millisecond timestamps")]
    InvalidPairTimestamp,
    #[error("user row must strictly precede assistant row")]
    PairOrderInvalid,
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
    #[error("unrecognized synchronous_commit setting {value:?} inside the pinned transaction")]
    UnexpectedDurability { value: String },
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
    conn: &mut PgConnection,
    thread_id: &str,
) -> Result<String, QueueAdmissionError> {
    sqlx::query_scalar::<_, String>(transitions::LOCK_THREAD)
        .bind(thread_id)
        .fetch_optional(conn)
        .await
        .map_err(sql_err("lock_thread"))?
        .ok_or(QueueAdmissionError::ThreadNotFound)
}

/// Shared-lock sibling of [`lock_thread_resource`]: read surfaces hold this so
/// the resource check and the projection read one consistent snapshot while
/// writers serialize against them.
async fn lock_thread_resource_share(
    conn: &mut PgConnection,
    thread_id: &str,
) -> Result<String, QueueAdmissionError> {
    sqlx::query_scalar::<_, String>(transitions::LOCK_THREAD_SHARE)
        .bind(thread_id)
        .fetch_optional(conn)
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
    conn: &mut PgConnection,
    thread_id: &str,
    admission_id: &str,
) -> Result<FullRow, QueueAdmissionError> {
    let row = sqlx::query(transitions::LOCK_ADMISSION)
        .bind(thread_id)
        .bind(admission_id)
        .fetch_optional(conn)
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

const FINGERPRINT_VERSION: u8 = 1;
const FINGERPRINT_COMPLETED: u8 = 1;
const FINGERPRINT_KNOWN_FAILED: u8 = 2;

/// The validated transcript pair carried by a `Completed` settlement, in
/// canonical user-then-assistant order, with the fingerprint computed over the
/// exact rows that will be appended.
struct PairedTranscript<'a> {
    user: NewMessage<'a>,
    assistant: NewMessage<'a>,
    fingerprint: Vec<u8>,
}

fn fingerprint_field(hasher: &mut Sha256, bytes: &[u8]) -> Result<(), QueueAdmissionError> {
    let length = u64::try_from(bytes.len()).map_err(|_| QueueAdmissionError::InvalidPair)?;
    hasher.update(length.to_be_bytes());
    hasher.update(bytes);
    Ok(())
}

/// Versioned length-prefixed encoding of the exact ordered row ids, roles,
/// stored content bytes, and normalized UTC millisecond timestamps, hashed
/// with SHA-256. `None` encodes the distinct empty transcript of a
/// `KnownFailed` settlement.
fn settlement_fingerprint(
    pair: Option<(&NewMessage<'_>, i64, &NewMessage<'_>, i64)>,
) -> Result<Vec<u8>, QueueAdmissionError> {
    let mut hasher = Sha256::new();
    hasher.update([FINGERPRINT_VERSION]);
    match pair {
        Some((user, user_ms, assistant, assistant_ms)) => {
            hasher.update([FINGERPRINT_COMPLETED]);
            for (message, epoch_ms) in [(user, user_ms), (assistant, assistant_ms)] {
                fingerprint_field(&mut hasher, message.id.as_bytes())?;
                fingerprint_field(&mut hasher, message.role.as_bytes())?;
                fingerprint_field(&mut hasher, message.content.as_bytes())?;
                hasher.update(epoch_ms.to_be_bytes());
            }
        }
        None => hasher.update([FINGERPRINT_KNOWN_FAILED]),
    }
    Ok(hasher.finalize().to_vec())
}

const fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

const fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Days from the Unix epoch to a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let shifted_year = if month <= 2 { year - 1 } else { year };
    let era = if shifted_year >= 0 {
        shifted_year
    } else {
        shifted_year - 399
    } / 400;
    let year_of_era = shifted_year - era * 400;
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

struct UtcComponents {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    millis: u32,
}

fn invalid_timestamp<T>() -> Result<T, QueueAdmissionError> {
    Err(QueueAdmissionError::InvalidPairTimestamp)
}

fn parse_timestamp_field<T: std::str::FromStr>(
    value: &str,
    range: std::ops::Range<usize>,
) -> Result<T, QueueAdmissionError> {
    value
        .get(range)
        .ok_or(QueueAdmissionError::InvalidPairTimestamp)?
        .parse()
        .map_err(|_| QueueAdmissionError::InvalidPairTimestamp)
}

fn check_timestamp_shape(bytes: &[u8]) -> Result<(), QueueAdmissionError> {
    if bytes.len() != 24 {
        return invalid_timestamp();
    }
    for position in [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18, 20, 21, 22] {
        if !bytes.get(position).is_some_and(u8::is_ascii_digit) {
            return invalid_timestamp();
        }
    }
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
        || bytes.get(19) != Some(&b'.')
        || bytes.get(23) != Some(&b'Z')
    {
        return invalid_timestamp();
    }
    Ok(())
}

fn parse_utc_components(value: &str) -> Result<UtcComponents, QueueAdmissionError> {
    check_timestamp_shape(value.as_bytes())?;
    Ok(UtcComponents {
        year: parse_timestamp_field(value, 0..4)?,
        month: parse_timestamp_field(value, 5..7)?,
        day: parse_timestamp_field(value, 8..10)?,
        hour: parse_timestamp_field(value, 11..13)?,
        minute: parse_timestamp_field(value, 14..16)?,
        second: parse_timestamp_field(value, 17..19)?,
        millis: parse_timestamp_field(value, 20..23)?,
    })
}

fn utc_components_valid(components: &UtcComponents) -> bool {
    components.year != 0
        && components.month > 0
        && components.month <= 12
        && components.day > 0
        && components.day <= days_in_month(components.year, components.month)
        && components.hour <= 23
        && components.minute <= 59
        && components.second <= 59
}

/// Strict UTC millisecond timestamp `YYYY-MM-DDTHH:MM:SS.MMMZ`, normalized to
/// epoch milliseconds. Memory reads sort by ("createdAt", id), so the pair
/// ordering contract is enforced on these normalized instants.
pub fn parse_utc_millis(value: &str) -> Result<i64, QueueAdmissionError> {
    let components = parse_utc_components(value)?;
    // PostgreSQL rejects year zero on the timestamptz cast; rejecting it here
    // keeps the failure a typed InvalidPairTimestamp instead of a late
    // storage error.
    if !utc_components_valid(&components) {
        return invalid_timestamp();
    }
    let days = days_from_civil(
        components.year,
        i64::from(components.month),
        i64::from(components.day),
    );
    Ok(days * 86_400_000
        + i64::from(components.hour) * 3_600_000
        + i64::from(components.minute) * 60_000
        + i64::from(components.second) * 1_000
        + i64::from(components.millis))
}

/// The queued transcript representation production writers store: a v2
/// message object with format 2, a string content mirror equal byte-for-byte
/// to the single text part's text, and exactly one explicit text part. Any
/// mirror/part divergence, multi-part ambiguity, or non-object
/// providerMetadata is a metadata shape hazard and fails the fence.
fn validate_queued_transcript(content: &str) -> Result<(), QueueAdmissionError> {
    let malformed = || QueueAdmissionError::TranscriptAppend {
        source: MemoryError::TranscriptFormat(
            "body is not the queued v2 transcript representation",
        ),
    };
    let parsed: serde_json::Value = serde_json::from_str(content).map_err(|_| malformed())?;
    let object = parsed.as_object().ok_or_else(malformed)?;
    if object.get("format").and_then(serde_json::Value::as_i64) != Some(2) {
        return Err(malformed());
    }
    let mirror = object
        .get("content")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(malformed)?;
    let parts = object
        .get("parts")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(malformed)?;
    // The queued representation carries exactly one text part: the mirror and
    // the fingerprint both bind to parts[0], so a multi-part body is an
    // ambiguity the fence rejects rather than guesses at.
    if parts.len() != 1 {
        return Err(malformed());
    }
    let part_object = parts
        .first()
        .ok_or_else(malformed)?
        .as_object()
        .ok_or_else(malformed)?;
    let part_type = part_object
        .get("type")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(malformed)?;
    if part_type != "text" {
        return Err(malformed());
    }
    // providerMetadata is supported only as a JSON object; an array, scalar,
    // or null where an object belongs is a metadata shape hazard.
    if let Some(metadata) = part_object.get("providerMetadata")
        && !metadata.is_object()
    {
        return Err(malformed());
    }
    let part_text = part_object
        .get("text")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(malformed)?;
    if part_text != mirror {
        return Err(malformed());
    }
    Ok(())
}

fn validate_pair<'a>(
    settlement: &Settlement<'a>,
    thread_id: &str,
    resource_id: &str,
) -> Result<Option<PairedTranscript<'a>>, QueueAdmissionError> {
    let Settlement::Completed {
        user, assistant, ..
    } = settlement
    else {
        return Ok(None);
    };
    // The command names its two slots; an inverted arrangement is rejected,
    // not silently repaired, so the named-field contract holds end to end.
    let (user_row, assistant_row) = match (user.role, assistant.role) {
        ("user", "assistant") => (user, assistant),
        _ => return Err(QueueAdmissionError::InvalidPair),
    };
    for message in [user_row, assistant_row] {
        if message.thread_id != thread_id || message.resource_id != resource_id {
            return Err(QueueAdmissionError::TranscriptAppend {
                source: MemoryError::MessageScope,
            });
        }
    }
    if user_row.id.is_empty()
        || assistant_row.id.is_empty()
        || user_row.id == assistant_row.id
        || user_row.id.len() > MAX_OWNER_BYTES
        || assistant_row.id.len() > MAX_OWNER_BYTES
    {
        return Err(QueueAdmissionError::PairIdConflict);
    }
    let user_ms = parse_utc_millis(
        user_row
            .created_at
            .ok_or(QueueAdmissionError::InvalidPairTimestamp)?,
    )?;
    let assistant_ms = parse_utc_millis(
        assistant_row
            .created_at
            .ok_or(QueueAdmissionError::InvalidPairTimestamp)?,
    )?;
    if user_ms >= assistant_ms {
        return Err(QueueAdmissionError::PairOrderInvalid);
    }
    // Validate both transcript bodies as the queued v2 representation before
    // any lock is taken: the memory reader casts every stored body to jsonb,
    // so a scalar or non-v2 object would commit an unreadable receipt. Bound
    // the exact bytes that will be hashed and sent to PostgreSQL.
    // The hard byte bound is checked before any parse or hash so an
    // oversized body never reaches the JSON parser or the fingerprint.
    for row in [user_row, assistant_row] {
        validate_byte_bound(row.content, MAX_PAYLOAD_BYTES, || {
            QueueAdmissionError::TranscriptAppend {
                source: MemoryError::TranscriptFormat(
                    "transcript body exceeds the paired payload byte bound",
                ),
            }
        })?;
        validate_queued_transcript(row.content)?;
    }
    let fingerprint =
        settlement_fingerprint(Some((user_row, user_ms, assistant_row, assistant_ms)))?;
    Ok(Some(PairedTranscript {
        user: *user_row,
        assistant: *assistant_row,
        fingerprint,
    }))
}

async fn current_ms(conn: &mut PgConnection) -> Result<i64, QueueAdmissionError> {
    sqlx::query_scalar(transitions::NOW_SCALAR)
        .fetch_one(conn)
        .await
        .map_err(sql_err("now"))
}

async fn reserve_head(
    conn: &mut PgConnection,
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
        .fetch_optional(conn)
        .await
        .map_err(sql_err("reserve_head"))?;
    match reserved.as_ref().map(decode_full).transpose()? {
        Some(updated) => Ok(ClaimOutcome::Claimed(redact(&updated), false)),
        None => Ok(ClaimOutcome::AlreadyReserved(redact(head))),
    }
}

async fn reclaim_expired(
    conn: &mut PgConnection,
    thread_id: &str,
    head: &FullRow,
    owner: &str,
    lease_ms: i64,
) -> Result<ClaimOutcome, QueueAdmissionError> {
    let now = current_ms(conn).await?;
    let expired = head.lease_expires_at.is_some_and(|lease| lease <= now);
    if !expired {
        return Ok(ClaimOutcome::AlreadyReserved(redact(head)));
    }
    let reclaimed = sqlx::query(transitions::RECLAIM_RESERVED)
        .bind(thread_id)
        .bind(owner)
        .bind(lease_ms)
        .bind(&head.admission_id)
        .fetch_optional(conn)
        .await
        .map_err(sql_err("reclaim_reserved"))?;
    match reclaimed.as_ref().map(decode_full).transpose()? {
        Some(reclaimed) => Ok(ClaimOutcome::Claimed(redact(&reclaimed), true)),
        None => Ok(ClaimOutcome::AlreadyReserved(redact(head))),
    }
}

async fn convert_expired_effect(
    conn: &mut PgConnection,
    thread_id: &str,
    head: &FullRow,
) -> Result<ClaimOutcome, QueueAdmissionError> {
    let now = current_ms(conn).await?;
    let expired = head
        .effect_lease_expires_at
        .is_some_and(|deadline| deadline <= now);
    if !expired {
        return Ok(ClaimOutcome::EffectInFlight(redact(head)));
    }
    let converted = sqlx::query(transitions::CONVERT_EXPIRED_EFFECT)
        .bind(thread_id)
        .bind(&head.admission_id)
        .fetch_optional(conn)
        .await
        .map_err(sql_err("convert_expired_effect"))?;
    match converted.as_ref().map(decode_full).transpose()? {
        Some(converted) => Ok(ClaimOutcome::Blocked(redact(&converted))),
        None => Ok(ClaimOutcome::EffectInFlight(redact(head))),
    }
}

/// Private queue append adapter: settlement owns the pinned transaction, so
/// the public typed `append_turn_in` boundary receives a short `&mut
/// Transaction` reborrowed straight from the queue write.
async fn settle_effect_started(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
    permission: &EffectPermission,
    settlement: &Settlement<'_>,
    pair: Option<&PairedTranscript<'_>>,
    fingerprint: &[u8],
) -> Result<SettlementReceipt, QueueAdmissionError> {
    let settled = sqlx::query(transitions::SETTLE_ADMISSION)
        .bind(thread_id)
        .bind(settlement.state().as_str())
        .bind(settlement.detail())
        .bind(fingerprint)
        .bind(permission.admission_id())
        .bind(&permission.effect_token)
        .bind(permission.generation())
        .bind(&permission.attempt_owner)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|source| bound_or_sql(source, "settle_admission"))?;
    // State and fence were verified under the row lock above, so a missed
    // guarded update can only mean the live-deadline predicate failed at the
    // database clock.
    let row = settled.ok_or(QueueAdmissionError::EffectExpired)?;
    let admission_id: String = row
        .try_get("admission_id")
        .map_err(sql_err("settle_admission"))?;
    let state: String = row.try_get("state").map_err(sql_err("settle_admission"))?;
    if let Some(transcript) = pair {
        crate::pg::scarlett_memory::append_turn_in(
            tx,
            &[transcript.user, transcript.assistant],
            None,
        )
        .await
        .map_err(|source| QueueAdmissionError::TranscriptAppend { source })?;
    }
    Ok(SettlementReceipt {
        admission_id,
        state: AdmissionState::from_db(&state)?,
        already_settled: false,
    })
}

/// Terminal replay compares state, detail, and fingerprint. Detail equality
/// goes through PostgreSQL jsonb so key order and number form are normalized
/// by the database, not by Rust serialization. A missing older fingerprint
/// never matches: an old terminal row is a historical status, not proof of an
/// identical paired settlement.
async fn match_terminal_receipt(
    conn: &mut PgConnection,
    thread_id: &str,
    full: &FullRow,
    settlement: &Settlement<'_>,
    fingerprint: &[u8],
) -> Result<SettlementReceipt, QueueAdmissionError> {
    let row = sqlx::query(transitions::TERMINAL_REPLAY)
        .bind(thread_id)
        .bind(settlement.detail())
        .bind(&full.admission_id)
        .fetch_one(conn)
        .await
        .map_err(sql_err("terminal_replay"))?;
    let detail_matches: bool = row
        .try_get("detail_matches")
        .map_err(sql_err("terminal_replay"))?;
    let state_matches = full.state == settlement.state();
    let fingerprint_matches = full.settlement_fingerprint.as_deref() == Some(fingerprint);
    if state_matches && detail_matches && fingerprint_matches {
        return Ok(SettlementReceipt {
            admission_id: full.admission_id.clone(),
            state: full.state,
            already_settled: true,
        });
    }
    Err(QueueAdmissionError::ConflictingSettlement)
}

/// The pinned BEGIN every queue write runs under: READ COMMITTED isolation,
/// read-write mode, pinned at the transaction level so session defaults
/// cannot leak into the queue transaction.
const BEGIN_PINNED: &str = "BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE";

/// Transaction-local durability floor: applied only when the server's
/// in-transaction value is weaker (`off`, `local`); stronger settings stay
/// in force. `remote_write` is locally durable on commit but weaker than
/// `on` for standby crash durability, so it floors weaker sessions without
/// over-promising stronger ones.
const DURABILITY_FLOOR: &str = "SET LOCAL synchronous_commit = 'remote_write'";

/// One pooled checkout for a single queue write, guarded so an unfinalized
/// checkout is closed instead of reused. A cancelled caller, an unconfirmed
/// commit, or a failed rollback must never hand a live open transaction to
/// the next borrower. The guard arms close-on-drop synchronously; the pool
/// spawns the graceful close on drop, so no async work runs in `Drop`.
pub struct GuardedCheckout {
    pub conn: PoolConnection<Postgres>,
    finalized: bool,
}

impl GuardedCheckout {
    pub fn new(conn: PoolConnection<Postgres>) -> Self {
        Self {
            conn,
            finalized: false,
        }
    }

    /// Marks the checkout reusable: only after the server has confirmed the
    /// commit or the rollback does it return to the pool clean.
    pub fn finalize(&mut self) {
        self.finalized = true;
    }
}

impl Drop for GuardedCheckout {
    fn drop(&mut self) {
        if !self.finalized {
            self.conn.close_on_drop();
        }
    }
}

/// One pinned tracked transaction for a queue write: opened on a guarded
/// pool checkout, pinned to READ COMMITTED / READ WRITE at BEGIN, with a
/// transaction-local `remote_write` durability floor when the server's
/// in-transaction value is weaker, operator statement timeouts untouched,
/// and the session setting the connection carries back to the pool left
/// exactly as it arrived. Both pinned settings are captured inside the
/// transaction from the server's own SHOW responses, so tests assert what
/// the server actually ran instead of what the driver believes it configured.
pub struct QueueWrite<'a> {
    tx: Transaction<'a, Postgres>,
    isolation: String,
    durability: String,
}

impl QueueWrite<'_> {
    /// Opens the pinned transaction on an already-acquired checkout and
    /// applies the durability floor inside it. The caller owns the guarded
    /// checkout; every failure here leaves it unarmed, so the guard closes
    /// it instead of returning it open.
    pub async fn open<'a>(
        checkout: &'a mut PoolConnection<Postgres>,
    ) -> Result<QueueWrite<'a>, QueueAdmissionError> {
        let conn: &'a mut PgConnection = &mut *checkout;
        let mut tx: Transaction<'a, Postgres> = Transaction::<'a, Postgres>::begin(
            conn,
            Some(std::borrow::Cow::Borrowed(BEGIN_PINNED)),
        )
        .await
        .map_err(sql_err("begin"))?;
        // Transaction-local floor: raise only when weaker; leave stronger
        // server settings in force. The in-transaction value is probed
        // before SET so an already-strong session is not rewritten.
        let current: String = sqlx::query_scalar("SHOW synchronous_commit")
            .fetch_one(&mut *tx)
            .await
            .map_err(sql_err("synchronous_commit_probe"))?;
        match current.as_str() {
            "off" | "local" => {
                sqlx::query(DURABILITY_FLOOR)
                    .execute(&mut *tx)
                    .await
                    .map_err(sql_err("synchronous_commit_floor"))?;
            }
            "remote_write" | "on" | "remote_apply" => {}
            other => {
                return Err(QueueAdmissionError::UnexpectedDurability {
                    value: other.to_owned(),
                });
            }
        }
        // Capture what the server actually ran inside the pinned transaction.
        // `SHOW transaction_isolation` is the transaction-local value; the
        // session default can be stronger and must not leak into assertions.
        let isolation: String = sqlx::query_scalar("SHOW transaction_isolation")
            .fetch_one(&mut *tx)
            .await
            .map_err(sql_err("transaction_isolation_probe"))?;
        let durability: String = sqlx::query_scalar("SHOW synchronous_commit")
            .fetch_one(&mut *tx)
            .await
            .map_err(sql_err("synchronous_commit_capture"))?;
        Ok(QueueWrite {
            tx,
            isolation,
            durability,
        })
    }

    /// Short reborrow of the transaction's connection for the write body.
    pub fn conn(&mut self) -> &mut PgConnection {
        &mut self.tx
    }

    pub fn pinned_isolation(&self) -> &str {
        &self.isolation
    }

    pub fn pinned_durability(&self) -> &str {
        &self.durability
    }

    /// Commits the pinned transaction, consuming it. Only a confirmed
    /// commit lets the caller finalize the guarded checkout.
    pub async fn commit(self) -> Result<(), sqlx::Error> {
        self.tx.commit().await
    }

    /// Rolls back the pinned transaction, consuming it. The caller
    /// finalizes the checkout only on a confirmed rollback.
    pub async fn rollback(self) -> Result<(), sqlx::Error> {
        self.tx.rollback().await
    }
}

/// Consumes the pinned transaction after a body result. A confirmed
/// rollback reports the checkout as reusable; a failed rollback is logged
/// without replacing the caller's original typed error, and the checkout
/// is left unarmed so the guard closes it.
async fn rollback_and_report(
    write: QueueWrite<'_>,
    original: QueueAdmissionError,
) -> (QueueAdmissionError, bool) {
    match write.rollback().await {
        Ok(()) => (original, true),
        Err(rollback_source) => {
            log::warn!(
                "queue write rollback failed after {original}; checkout discarded: {rollback_source}"
            );
            (original, false)
        }
    }
}

/// Which commit-error mapping a settlement path carries: the first
/// settlement's unconfirmed commit is a lost acknowledgement (the pair and
/// receipt may already be durable), while a terminal replay's unconfirmed
/// commit is an ordinary commit failure.
enum SettleCommit {
    LostAck,
    Receipt,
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
    let mut guard = GuardedCheckout::new(pool.acquire().await.map_err(sql_err("acquire"))?);
    let mut write = QueueWrite::open(&mut guard.conn).await?;
    match admit_write(&mut write, request).await {
        Ok(receipt) => match write.commit().await {
            Ok(()) => {
                guard.finalize();
                Ok(receipt)
            }
            Err(source) => Err(sql_err("commit")(source)),
        },
        Err(source) => {
            let (error, reusable) = rollback_and_report(write, source).await;
            if reusable {
                guard.finalize();
            }
            Err(error)
        }
    }
}

async fn admit_write(
    write: &mut QueueWrite<'_>,
    request: &AdmissionRequest<'_>,
) -> Result<AdmissionReceipt, QueueAdmissionError> {
    let thread_resource = lock_thread_resource(write.conn(), request.thread_id).await?;
    check_resource(&thread_resource, request.resource_id)?;
    if let Some(retry_key) = request.retry_key {
        // Payload equality is decided by jsonb in SQL, not by a Rust Map
        // comparison: jsonb equality normalizes key order and number form,
        // which the preserve_order serde map would not.
        let existing = sqlx::query(transitions::RETRY_LOOKUP)
            .bind(request.thread_id)
            .bind(retry_key)
            .bind(&request.payload)
            .fetch_optional(write.conn())
            .await
            .map_err(sql_err("retry_lookup"))?;
        if let Some(row) = existing {
            let full = decode_full(&row)?;
            let payload_matches: bool = row
                .try_get("payload_matches")
                .map_err(sql_err("retry_payload_match"))?;
            if payload_matches {
                return Ok(AdmissionReceipt::Replayed(redact(&full)));
            }
            return Err(QueueAdmissionError::RetryKeyConflict {
                admission_id: full.admission_id,
            });
        }
    }
    let depth: i64 = sqlx::query_scalar(transitions::DEPTH_COUNT)
        .bind(request.thread_id)
        .fetch_one(write.conn())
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
        .fetch_one(write.conn())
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
        .fetch_one(write.conn())
        .await
        .map_err(|source| bound_or_sql(source, "insert_admission"))?;
    let full = decode_full(&row)?;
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
    let mut guard = GuardedCheckout::new(pool.acquire().await.map_err(sql_err("acquire"))?);
    let mut write = QueueWrite::open(&mut guard.conn).await?;
    match claim_write(&mut write, resource_id, thread_id, owner, lease_ms).await {
        Ok(outcome) => match write.commit().await {
            Ok(()) => {
                guard.finalize();
                Ok(outcome)
            }
            Err(source) => Err(sql_err("commit_claim")(source)),
        },
        Err(source) => {
            let (error, reusable) = rollback_and_report(write, source).await;
            if reusable {
                guard.finalize();
            }
            Err(error)
        }
    }
}

async fn claim_write(
    write: &mut QueueWrite<'_>,
    resource_id: &str,
    thread_id: &str,
    owner: &str,
    lease_ms: i64,
) -> Result<ClaimOutcome, QueueAdmissionError> {
    let thread_resource = lock_thread_resource(write.conn(), thread_id).await?;
    check_resource(&thread_resource, resource_id)?;
    let head = sqlx::query(transitions::HEAD_ADMISSION)
        .bind(thread_id)
        .fetch_optional(write.conn())
        .await
        .map_err(sql_err("head_admission"))?;
    let Some(row) = head else {
        return Ok(ClaimOutcome::NothingToClaim);
    };
    let full = decode_full(&row)?;
    let result = match full.state {
        AdmissionState::Queued => {
            reserve_head(write.conn(), thread_id, &full, owner, lease_ms).await?
        }
        AdmissionState::Reserved => {
            reclaim_expired(write.conn(), thread_id, &full, owner, lease_ms).await?
        }
        AdmissionState::EffectStarted => {
            convert_expired_effect(write.conn(), thread_id, &full).await?
        }
        AdmissionState::OutcomeUnknown => ClaimOutcome::Blocked(redact(&full)),
        // HEAD_ADMISSION filters to the four claimable states; a terminal head
        // means the row diverged from that filter. Surface it as a typed error
        // instead of masking it as a generic block.
        AdmissionState::Completed | AdmissionState::KnownFailed => {
            return Err(QueueAdmissionError::NotClaimed { state: full.state });
        }
    };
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
    let mut guard = GuardedCheckout::new(pool.acquire().await.map_err(sql_err("acquire"))?);
    let mut write = QueueWrite::open(&mut guard.conn).await?;
    match begin_effect_write(
        &mut write,
        resource_id,
        thread_id,
        admission_id,
        expected_generation,
        owner,
        effect_lease_ms,
    )
    .await
    {
        Ok(permission) => match write.commit().await {
            Ok(()) => {
                guard.finalize();
                Ok(permission)
            }
            Err(source) => Err(sql_err("commit")(source)),
        },
        Err(source) => {
            let (error, reusable) = rollback_and_report(write, source).await;
            if reusable {
                guard.finalize();
            }
            Err(error)
        }
    }
}

async fn begin_effect_write(
    write: &mut QueueWrite<'_>,
    resource_id: &str,
    thread_id: &str,
    admission_id: &str,
    expected_generation: i64,
    owner: &str,
    effect_lease_ms: i64,
) -> Result<EffectPermission, QueueAdmissionError> {
    let locked_thread = lock_thread_resource(write.conn(), thread_id).await?;
    check_resource(&locked_thread, resource_id)?;
    let full = lock_admission_row(write.conn(), thread_id, admission_id).await?;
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
                .fetch_optional(write.conn())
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
    settlement: &Settlement<'_>,
) -> Result<SettlementReceipt, QueueAdmissionError> {
    if permission.thread_id() != thread_id || permission.resource_id() != resource_id {
        return Err(QueueAdmissionError::AdmissionNotFound);
    }
    let pair = validate_pair(settlement, thread_id, resource_id)?;
    validate_json_bound(settlement.detail(), MAX_DETAIL_BYTES, || {
        QueueAdmissionError::DetailTooLarge
    })?;
    let fingerprint = match pair.as_ref() {
        Some(transcript) => transcript.fingerprint.clone(),
        None => settlement_fingerprint(None)?,
    };
    let admission_id = permission.admission_id().to_owned();
    let mut guard = GuardedCheckout::new(pool.acquire().await.map_err(sql_err("acquire"))?);
    let mut write = QueueWrite::open(&mut guard.conn).await?;
    match settle_write(
        &mut write,
        resource_id,
        thread_id,
        permission,
        settlement,
        pair.as_ref(),
        &fingerprint,
    )
    .await
    {
        Ok((receipt, kind)) => match write.commit().await {
            Ok(()) => {
                guard.finalize();
                Ok(receipt)
            }
            Err(source) => Err(match kind {
                // A commit error here means the acknowledgement was lost, not
                // that the commit failed: the pair and receipt may already be
                // durable. Retry settle_admission_turn with the same permission;
                // never call begin_effect again to recover a settlement.
                SettleCommit::LostAck => QueueAdmissionError::LostAck {
                    admission_id,
                    source,
                },
                SettleCommit::Receipt => sql_err("commit")(source),
            }),
        },
        Err(source) => {
            let (error, reusable) = rollback_and_report(write, source).await;
            if reusable {
                guard.finalize();
            }
            Err(error)
        }
    }
}

async fn settle_write(
    write: &mut QueueWrite<'_>,
    resource_id: &str,
    thread_id: &str,
    permission: &EffectPermission,
    settlement: &Settlement<'_>,
    pair: Option<&PairedTranscript<'_>>,
    fingerprint: &[u8],
) -> Result<(SettlementReceipt, SettleCommit), QueueAdmissionError> {
    let locked_thread = lock_thread_resource(write.conn(), thread_id).await?;
    check_resource(&locked_thread, resource_id)?;
    let full = lock_admission_row(write.conn(), thread_id, permission.admission_id()).await?;
    check_resource(&full.resource_id, resource_id)?;
    fence_settlement(&full, permission)?;
    match full.state {
        AdmissionState::EffectStarted => {
            if full.effect_lease_expires_at.is_none() {
                return Err(QueueAdmissionError::MissingEffectDeadline);
            }
            let receipt = settle_effect_started(
                &mut write.tx,
                thread_id,
                permission,
                settlement,
                pair,
                fingerprint,
            )
            .await?;
            // The caller commits and maps a commit failure to LostAck: the
            // pair and receipt may already be durable even when the ack is
            // lost. Retry settle_admission_turn with the same permission;
            // never call begin_effect again to recover a settlement.
            Ok((receipt, SettleCommit::LostAck))
        }
        AdmissionState::Completed | AdmissionState::KnownFailed => {
            let receipt =
                match_terminal_receipt(write.conn(), thread_id, &full, settlement, fingerprint)
                    .await?;
            Ok((receipt, SettleCommit::Receipt))
        }
        other => Err(QueueAdmissionError::NotClaimed { state: other }),
    }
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
