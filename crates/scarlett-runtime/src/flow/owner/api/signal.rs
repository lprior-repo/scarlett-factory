//! Durable run-signal requests and exact-attempt interrupt delivery.
//!
//! `flow.run_signal` is the durable outbox for run controls. Producers only
//! record intent through [`request_signal_in`]; consumers fence every effect on
//! the exact step attempt, so a restart replays a pending row instead of losing
//! it and a stale claimant can never apply or acknowledge another claimant's
//! work.
//!
//! Steer rows are consumed by the model session (`flow/steps/model/session.rs`)
//! and become the session's next turn input; they are fenced on the exact claim
//! because a stale claimant must never compose a turn input.
//!
//! Interrupt rows are drained through [`pending_interrupts`] / [`apply_interrupt`],
//! which write the existing exact-attempt `flow.step.signal` column: the worker
//! aborts the in-flight model request and the session turn is closed as
//! interrupted. Interrupts are consumed per *attempt*, not per claim: the claim
//! number recorded on the row is the claim that was live at request time, and a
//! re-claim of the same still-running attempt must still see the interrupt. The
//! write itself is fenced on the caller's current `claim_no` + `claimed_by`, and
//! a caller that does not hold the claim acknowledges nothing. The signal column
//! is the delivery, so the row is acknowledged in the same transaction.
//!
//! An interrupt cancels that step firing; it does not yet resume the session
//! with a follow-up turn inside the same firing.

use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::{ENGINE_VERSION, invalid};
use crate::flow::steps::{Job, StepKind, model::Model};
use crate::flow::store::codec;
use crate::flow::store::types::{MAX_PAYLOAD, StepClaim, StepKey};

pub const MAX_SIGNAL_DEDUPE_BYTES: usize = 128;
pub const MAX_SIGNAL_NODE_BYTES: usize = 64;
pub const MAX_PENDING_INTERRUPTS: i64 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalKind {
    Steer,
    Interrupt,
}

impl SignalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::Interrupt => "interrupt",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalMode {
    Cancel,
    Kill,
}

impl SignalMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cancel => "cancel",
            Self::Kill => "kill",
        }
    }

    fn parse(value: &str) -> Result<Self, sqlx::Error> {
        match value {
            "cancel" => Ok(Self::Cancel),
            "kill" => Ok(Self::Kill),
            _ => Err(invalid("invalid signal mode")),
        }
    }
}

/// One control request, addressed at an exact live model step attempt.
///
/// `stage` is always the resolved node name, never a user-supplied ambiguous
/// label; the caller resolves the attempt, claim and node before recording.
/// `mode` is the interrupt delivery mode; steer rows are always `Cancel` and
/// never touch the cancel/kill signal column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalRequest {
    pub command_id: Uuid,
    pub key: StepKey,
    pub claim_no: i64,
    pub kind: SignalKind,
    pub stage: Option<String>,
    pub text: Option<String>,
    pub dedupe_key: String,
    pub mode: SignalMode,
}

impl SignalRequest {
    fn node(&self) -> Result<&str, sqlx::Error> {
        let node = self.stage.as_deref().unwrap_or_default();
        if node.is_empty()
            || node.len() > MAX_SIGNAL_NODE_BYTES
            || !node.is_ascii()
            || node.chars().any(char::is_control)
        {
            return Err(invalid("invalid signal stage"));
        }
        Ok(node)
    }

    fn validate(&self) -> Result<(), sqlx::Error> {
        if self.command_id.is_nil()
            || self.key.run_id.is_nil()
            || self.key.execution < 0
            || self.key.firing < 1
            || self.key.attempt < 0
            || self.claim_no < 1
        {
            return Err(invalid("invalid signal identity"));
        }
        if self.dedupe_key.is_empty()
            || self.dedupe_key.len() > MAX_SIGNAL_DEDUPE_BYTES
            || !self.dedupe_key.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(invalid("invalid signal dedupe key"));
        }
        self.node()?;
        match self.kind {
            SignalKind::Steer => {
                if self.mode != SignalMode::Cancel {
                    return Err(invalid("steer signal mode must be cancel"));
                }
                match self.text.as_deref() {
                    Some(text) if !text.is_empty() && text.len() <= MAX_PAYLOAD => {}
                    _ => return Err(invalid("invalid steer text")),
                }
            }
            SignalKind::Interrupt => {
                if let Some(text) = self.text.as_deref()
                    && (text.is_empty() || text.len() > MAX_PAYLOAD)
                {
                    return Err(invalid("invalid interrupt text"));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalOutcome {
    /// Durably recorded; a consumer still has to apply it.
    Accepted,
    /// The identical command was already recorded. `delivered` is true only
    /// when a consumer already applied it.
    Duplicate { delivered: bool },
    /// The run moved to another execution.
    Stale,
    /// No live model attempt matches the request's exact fence.
    NotTarget,
    /// The run is not running.
    Ended,
}

#[derive(Debug)]
struct ExistingSignal {
    command_id: Uuid,
    key: StepKey,
    claim_no: i64,
    kind: String,
    node: String,
    text: Option<String>,
    dedupe_key: String,
    mode: String,
    outcome: Option<String>,
}

impl ExistingSignal {
    fn same_request(&self, request: &SignalRequest) -> bool {
        self.command_id == request.command_id
            && self.key == request.key
            && self.claim_no == request.claim_no
            && self.kind == request.kind.as_str()
            && self.node == request.stage.as_deref().unwrap_or_default()
            && self.text == request.text
            && self.dedupe_key == request.dedupe_key
            && self.mode == request.mode.as_str()
    }
}

fn read_existing(row: &sqlx::postgres::PgRow) -> Result<ExistingSignal, sqlx::Error> {
    Ok(ExistingSignal {
        command_id: row.try_get("command_id")?,
        key: StepKey {
            run_id: row.try_get("run_id")?,
            execution: row.try_get("execution")?,
            firing: row.try_get("firing")?,
            attempt: row.try_get("attempt")?,
        },
        claim_no: row.try_get("claim_no")?,
        kind: row.try_get("kind")?,
        node: row.try_get::<Option<String>, _>("stage")?.unwrap_or_default(),
        text: row.try_get("text")?,
        dedupe_key: row.try_get("dedupe_key")?,
        mode: row.try_get("mode")?,
        outcome: row.try_get("outcome")?,
    })
}

/// Lock any row already recorded for this command id or dedupe key and classify
/// it. Reusing either identity for a different payload is a protocol error, never
/// a silent duplicate.
async fn existing_signal(
    tx: &mut Transaction<'_, Postgres>,
    request: &SignalRequest,
) -> Result<Option<SignalOutcome>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT command_id,run_id,execution,firing,attempt,claim_no,kind,stage,text,
                dedupe_key,mode,outcome
         FROM flow.run_signal
         WHERE command_id=$1 OR (run_id=$2 AND dedupe_key=$3)
         FOR UPDATE",
    )
    .bind(request.command_id)
    .bind(request.key.run_id)
    .bind(&request.dedupe_key)
    .fetch_all(&mut **tx)
    .await?;
    let mut duplicate = None;
    for row in &rows {
        let existing = read_existing(row)?;
        if !existing.same_request(request) {
            return Err(invalid("conflicting signal command identity"));
        }
        duplicate = Some(SignalOutcome::Duplicate {
            delivered: existing.outcome.as_deref() == Some("applied"),
        });
    }
    Ok(duplicate)
}

/// Record one signal inside the caller's transaction.
///
/// The run row is locked and the exact attempt fence is checked before insert,
/// so an accepted row always named a live model attempt when it was recorded.
/// Delivery is still fenced again by the consumer; acceptance is not delivery.
pub async fn request_signal_in(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    request: &SignalRequest,
    actor: &crate::api_runs::control::Actor,
) -> Result<SignalOutcome, sqlx::Error> {
    request.validate()?;
    if project.is_empty() || project.len() > 256 {
        return Err(invalid("invalid signal project"));
    }
    let run = sqlx::query_as::<_, (String, i32)>(
        "SELECT status,execution FROM flow.run
         WHERE project_id=$1 AND run_id=$2 AND engine_version=$3
         FOR NO KEY UPDATE",
    )
    .bind(project)
    .bind(request.key.run_id)
    .bind(ENGINE_VERSION)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((status, execution)) = run else {
        return Ok(SignalOutcome::NotTarget);
    };
    if !matches!(status.as_str(), "running" | "waiting-budget") {
        return Ok(SignalOutcome::Ended);
    }
    if execution != request.key.execution {
        return Ok(SignalOutcome::Stale);
    }
    if let Some(outcome) = existing_signal(tx, request).await? {
        return Ok(outcome);
    }
    // Serialize with claim_for's step lock and adopt_unresolved_steer. If the
    // adoption commits first, this exact claim no longer matches and no row is
    // inserted. If this read locks first, adoption waits and then re-addresses
    // the inserted steer to the new claim. Keep this after existing_signal:
    // consumers lock signal rows before step rows.
    let body = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT body FROM flow.step
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND claim_no=$5
           AND state='running' AND queue='model' AND claimed_by IS NOT NULL
         FOR UPDATE",
    )
    .bind(request.key.run_id)
    .bind(request.key.execution)
    .bind(request.key.firing)
    .bind(request.key.attempt)
    .bind(request.claim_no)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(body) = body else {
        return Ok(SignalOutcome::NotTarget);
    };
    let job: Job = serde_json::from_str(&codec::unpack(&body)?)
        .map_err(|_| invalid("invalid model step body"))?;
    if job.kind != Model::NAME || job.node != request.node()? {
        return Ok(SignalOutcome::NotTarget);
    }
    let inserted = sqlx::query(
        "INSERT INTO flow.run_signal
             (command_id,run_id,execution,firing,attempt,claim_no,kind,stage,text,dedupe_key,mode)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
         ON CONFLICT DO NOTHING",
    )
    .bind(request.command_id)
    .bind(request.key.run_id)
    .bind(request.key.execution)
    .bind(request.key.firing)
    .bind(request.key.attempt)
    .bind(request.claim_no)
    .bind(request.kind.as_str())
    .bind(request.node()?)
    .bind(request.text.as_deref())
    .bind(&request.dedupe_key)
    .bind(request.mode.as_str())
    .execute(&mut **tx)
    .await?;
    if inserted.rows_affected() == 1 {
        if request.kind == SignalKind::Steer {
            super::audit::record_intervention(tx, project, request.key.run_id, request.stage.as_deref(), "steering", actor).await?;
        }
        return Ok(SignalOutcome::Accepted);
    }
    existing_signal(tx, request)
        .await?
        .ok_or_else(|| invalid("signal insert conflict without existing row"))
}

/// Record one signal in its own transaction.
pub async fn request_signal(
    pool: &PgPool,
    project: &str,
    request: &SignalRequest,
    actor: &crate::api_runs::control::Actor,
) -> Result<SignalOutcome, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let outcome = request_signal_in(&mut tx, project, request, actor).await?;
    tx.commit().await?;
    Ok(outcome)
}

/// One unacknowledged interrupt addressed at this exact step attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingInterrupt {
    pub command_id: Uuid,
    pub mode: SignalMode,
}

fn claim_params(claim: &StepClaim) -> Result<(), sqlx::Error> {
    if claim.claim_no < 1
        || claim.owner.is_empty()
        || claim.key.execution < 0
        || claim.key.attempt < 0
    {
        return Err(invalid("invalid interrupt claim identity"));
    }
    Ok(())
}

/// Pending interrupt rows for this exact attempt `(run, execution, firing, attempt)`.
///
/// Deliberately not filtered on the row's `claim_no`: a re-claim of the same
/// still-running attempt gets a new claim number and must still deliver an
/// interrupt that was requested against the earlier claim. The write in
/// [`apply_interrupt_in`] is fenced on the caller's current claim instead.
pub async fn pending_interrupts(
    pool: &PgPool,
    claim: &StepClaim,
    limit: i64,
) -> Result<Vec<PendingInterrupt>, sqlx::Error> {
    claim_params(claim)?;
    let bounded = limit.clamp(1, MAX_PENDING_INTERRUPTS);
    let rows = sqlx::query(
        "SELECT command_id,mode FROM flow.run_signal
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
           AND kind='interrupt' AND acked_at IS NULL AND outcome IS NULL
         ORDER BY requested_at,command_id LIMIT $5",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(bounded)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(PendingInterrupt {
                command_id: row.try_get("command_id")?,
                mode: SignalMode::parse(&row.try_get::<String, _>("mode")?)?,
            })
        })
        .collect()
}

/// Acknowledge one interrupt row inside the caller's transaction.
async fn ack_interrupt(
    tx: &mut Transaction<'_, Postgres>,
    command_id: Uuid,
    outcome: &str,
) -> Result<(), sqlx::Error> {
    let result = sqlx::query(
        "UPDATE flow.run_signal
         SET outcome=$2, applied_at=clock_timestamp(), acked_at=clock_timestamp()
         WHERE command_id=$1 AND kind='interrupt' AND outcome IS NULL AND acked_at IS NULL",
    )
    .bind(command_id)
    .bind(outcome)
    .execute(&mut **tx)
    .await?;
    assert!(result.rows_affected() <= 1, "one signal row per command");
    Ok(())
}

/// Apply one interrupt inside the caller's transaction.
///
/// Returns true only when the caller holds the running claim and the attempt's
/// `flow.step.signal` is set to this interrupt's mode (by this call or already);
/// the caller may then cancel its local token. Returns false when another claim
/// owns the attempt (nothing is acknowledged, so the real claimant still sees the
/// row) or when the attempt is already terminal (the row is acknowledged stale).
///
/// The step signal update and the signal acknowledgement commit or roll back
/// together; the signal column survives claim loss, so a recovered worker still
/// observes it through the normal renewal path.
pub async fn apply_interrupt_in(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
    pending: &PendingInterrupt,
) -> Result<bool, sqlx::Error> {
    claim_params(claim)?;
    let mode = pending.mode.as_str();
    let locked = sqlx::query(
        "SELECT command_id,mode FROM flow.run_signal
         WHERE command_id=$1 AND run_id=$2 AND execution=$3 AND firing=$4 AND attempt=$5
           AND kind='interrupt' AND acked_at IS NULL AND outcome IS NULL
         FOR UPDATE",
    )
    .bind(pending.command_id)
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = locked else {
        return Ok(false);
    };
    let recorded = SignalMode::parse(&row.try_get::<String, _>("mode")?)?;
    if recorded != pending.mode {
        return Err(invalid("conflicting interrupt mode"));
    }
    let held = sqlx::query_scalar::<_, Option<String>>(
        "SELECT signal FROM flow.step
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
           AND claim_no=$5 AND claimed_by=$6 AND state='running'
         FOR UPDATE",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .bind(&claim.owner)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(signal) = held else {
        // We do not hold this attempt. Only resolve the row when the attempt is
        // provably over; otherwise leave it for the claimant that does hold it.
        let state = sqlx::query_scalar::<_, String>(
            "SELECT state FROM flow.step
             WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4",
        )
        .bind(claim.key.run_id)
        .bind(claim.key.execution)
        .bind(claim.key.firing)
        .bind(claim.key.attempt)
        .fetch_optional(&mut **tx)
        .await?;
        if state.as_deref().is_none_or(|state| state != "running") {
            ack_interrupt(tx, pending.command_id, "stale").await?;
        }
        return Ok(false);
    };
    let outcome = match signal.as_deref() {
        None => {
            sqlx::query(
                "UPDATE flow.step SET signal=$6
                 WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
                   AND claim_no=$5 AND claimed_by=$7 AND state='running' AND signal IS NULL",
            )
            .bind(claim.key.run_id)
            .bind(claim.key.execution)
            .bind(claim.key.firing)
            .bind(claim.key.attempt)
            .bind(claim.claim_no)
            .bind(mode)
            .bind(&claim.owner)
            .execute(&mut **tx)
            .await?;
            "applied"
        }
        Some(existing) if existing == mode => "duplicate",
        // A late cancel must not make the worker cancel only its softer token
        // after a kill was already delivered. Resolve the row, but report that
        // this request did not apply its requested mode.
        Some("kill") if mode == "cancel" => {
            ack_interrupt(tx, pending.command_id, "duplicate").await?;
            return Ok(false);
        }
        // Kill dominates cancel, matching the engine's own control handling.
        Some("cancel") if mode == "kill" => {
            sqlx::query(
                "UPDATE flow.step SET signal='kill'
                 WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
                   AND claim_no=$5 AND claimed_by=$6 AND state='running' AND signal='cancel'",
            )
            .bind(claim.key.run_id)
            .bind(claim.key.execution)
            .bind(claim.key.firing)
            .bind(claim.key.attempt)
            .bind(claim.claim_no)
            .bind(&claim.owner)
            .execute(&mut **tx)
            .await?;
            "applied"
        }
        Some(_) => "duplicate",
    };
    ack_interrupt(tx, pending.command_id, outcome).await?;
    Ok(true)
}

/// Resolve interrupt rows whose attempt can no longer run.
///
/// Called once a worker finishes (completes, cancels or kills) a step attempt:
/// any interrupt still unacknowledged for an attempt with no running step is
/// acknowledged stale instead of staying pending forever. Rows for an attempt
/// that is still running are left untouched for its claimant.
pub async fn ack_finished_interrupts(pool: &PgPool, key: StepKey) -> Result<(), sqlx::Error> {
    if key.run_id.is_nil() || key.execution < 0 || key.attempt < 0 {
        return Err(invalid("invalid finished interrupt identity"));
    }
    let mut tx = pool.begin().await?;
    // request_signal_in takes this lock before checking the live attempt and
    // inserting. Taking it here too prevents a producer from committing a new
    // pending row immediately after this sweep has observed the terminal step.
    let locked = sqlx::query_scalar::<_, i32>(
        "SELECT execution FROM flow.run WHERE run_id=$1 AND engine_version=$2 FOR NO KEY UPDATE",
    )
    .bind(key.run_id)
    .bind(ENGINE_VERSION)
    .fetch_optional(&mut *tx)
    .await?;
    if locked != Some(key.execution) {
        tx.rollback().await?;
        return Ok(());
    }
    sqlx::query(
        "UPDATE flow.run_signal r
         SET outcome='stale', applied_at=clock_timestamp(), acked_at=clock_timestamp()
         WHERE r.run_id=$1 AND r.execution=$2 AND r.firing=$3 AND r.attempt=$4
           AND r.kind='interrupt' AND r.acked_at IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM flow.step s
               WHERE s.run_id=r.run_id AND s.execution=r.execution
                 AND s.firing=r.firing AND s.attempt=r.attempt AND s.state='running'
           )",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Apply one interrupt in its own transaction.
pub async fn apply_interrupt(
    pool: &PgPool,
    claim: &StepClaim,
    pending: &PendingInterrupt,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let applied = apply_interrupt_in(&mut tx, claim, pending).await?;
    tx.commit().await?;
    Ok(applied)
}
