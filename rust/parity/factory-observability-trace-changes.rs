//! Versioned outbox install for the root-change audit trail on public.mastra_ai_spans.
//!
//! The first install runs as one transaction: a dedicated advisory lock serializes
//! concurrent instances, ACCESS EXCLUSIVE on mastra_ai_spans blocks concurrent span
//! writes while the migration SQL installs the outbox table, indexes, trigger
//! function, and the deterministic one-time root backfill. Ordinary startups take a
//! catalog-only probe and never touch writer locks.
//!
//! Restore-state fence (three probes, one read connection each):
//!   1. unlocked pool probe — cheap fast path; on Ready returns with no locks at all.
//!   2. probe inside the install transaction, after the advisory lock, at READ
//!      COMMITTED — the fresh statement snapshot observes a concurrent installer
//!      that committed while this instance waited on the lock, so it never stacks a
//!      second base writer lock.
//!   3. probe immediately after LOCK TABLE ... ACCESS EXCLUSIVE and immediately
//!      before INSTALL_SQL — observes a commit that landed between probe 2 and the
//!      lock acquisition.
//!
//! Every probe is catalog-only plus a guarded ledger read. The ledger
//! (scarlett_span_changes_schema) is read through a CASE that only touches it when
//! it exists, taking an ACCESS SHARE lock on it for the duration of each probe
//! statement; that is the sole user-table lock a ready probe takes. The base table
//! mastra_ai_spans is never writer-locked unless a probe says RunInstall. Absent
//! relations fail closed as Protocol errors rather than being silently repaired.
//!
//! Ready requires the exact allowed ledger version set {1,2}, the trigger signature
//! (enabled, row-level AFTER INSERT/UPDATE/DELETE, tgtype 29, no UPDATE OF list, no
//! WHEN, no args, correct function OID), a removed column on the outbox, and a
//! trigger body canonically matching the compiled v2 SQL. A genuine ledger {1} is
//! accepted with either the trusted legacy v1 body or a pre-added compatible v2
//! body, and completed idempotently by INSTALL_SQL (which gates its own reseed on
//! the version marker). Any other shape is a hard Protocol failure.
#![deny(clippy::unwrap_used, clippy::expect_used)]

use sqlx::{PgPool, Row};

use super::changes_status::{
    canonicalize, compiled_function_body, EXPECTED_TGTYPE, TRACE_LEGACY_V1_FUNCTION_BODY,
};

/// Dedicated advisory lock serializing span-changes installs across instances.
/// Distinct from fresh_schema's startup lock so the two never nest in reverse order;
/// overlapping fresh_schema DDL and this install serialize on the table lock instead.
const SPAN_CHANGES_INSTALL_LOCK: i64 = 7_214_013_108;

const INSTALL_SQL: &str = include_str!("factory-observability-trace-changes.sql");

/// Catalog-only fence probe. Always returns exactly one row: the LEFT JOIN LATERAL
/// over the trigger keeps the row even when no trigger exists, and the ledger read
/// is guarded by to_regclass so an absent ledger never errors the probe.
const PROBE_SQL: &str = "
SELECT
    to_regclass('public.mastra_ai_spans') IS NOT NULL AS base_present,
    to_regclass('public.scarlett_span_changes') IS NOT NULL AS outbox_present,
    to_regclass('public.scarlett_span_changes_schema') IS NOT NULL AS ledger_present,
    CASE WHEN to_regclass('public.scarlett_span_changes_schema') IS NOT NULL
         THEN (SELECT coalesce(array_agg(version ORDER BY version), '{}'::integer[])
               FROM public.scarlett_span_changes_schema)
         ELSE '{}'::integer[] END AS ledger_versions,
    EXISTS (SELECT 1 FROM pg_attribute
            WHERE attrelid = to_regclass('public.scarlett_span_changes')
              AND attname = 'removed' AND NOT attisdropped) AS removed_present,
    t.tgtype AS tgtype,
    t.tgenabled::text AS tgenabled,
    (t.tgattr = '{}'::text[]) AS no_update_of,
    (t.tgqual IS NULL) AS no_when,
    (t.tgnargs = 0) AS no_args,
    (t.oid IS NOT NULL AND EXISTS (
        SELECT 1 FROM pg_depend d
        WHERE d.refclassid = 'pg_proc'::regclass
          AND d.objid = t.oid
          AND d.refobjid = to_regproc('public.scarlett_span_changes_audit')
    )) AS func_oid_ok,
    (SELECT p.prosrc FROM pg_proc p
     WHERE p.oid = to_regproc('public.scarlett_span_changes_audit')) AS prosrc
FROM (SELECT 1) AS one
LEFT JOIN LATERAL (
    SELECT tt.oid, tt.tgtype, tt.tgenabled, tt.tgattr, tt.tgqual, tt.tgnargs
    FROM pg_trigger tt
    JOIN pg_class c ON c.oid = tt.tgrelid
    JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = 'public'
      AND c.relname = 'mastra_ai_spans'
      AND tt.tgname = 'scarlett_span_changes_root_audit'
      AND NOT tt.tgisinternal
    LIMIT 1
) t ON true";

/// Fence outcome for one probe of the trace feed.
enum TraceFence {
    /// Live schema is a genuinely ready v2 capture; no locks, no SQL.
    Ready,
    /// Pristine base or genuine legacy v1; run INSTALL_SQL (idempotent for both).
    RunInstall,
    /// Inconsistent or unsupported state; fail closed without repairing.
    Reject(String),
}

/// Decoded catalog state for one trace probe.
struct TraceProbeState {
    base_present: bool,
    outbox_present: bool,
    ledger_present: bool,
    ledger_versions: Vec<i32>,
    removed_present: bool,
    tgtype: Option<i32>,
    tgenabled: Option<String>,
    no_update_of: Option<bool>,
    no_when: Option<bool>,
    no_args: Option<bool>,
    func_oid_ok: bool,
    prosrc: Option<String>,
}

impl TraceProbeState {
    fn from_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            base_present: row.try_get("base_present")?,
            outbox_present: row.try_get("outbox_present")?,
            ledger_present: row.try_get("ledger_present")?,
            ledger_versions: row.try_get("ledger_versions")?,
            removed_present: row.try_get("removed_present")?,
            tgtype: row.try_get("tgtype")?,
            tgenabled: row.try_get("tgenabled")?,
            no_update_of: row.try_get("no_update_of")?,
            no_when: row.try_get("no_when")?,
            no_args: row.try_get("no_args")?,
            func_oid_ok: row.try_get("func_oid_ok")?,
            prosrc: row.try_get("prosrc")?,
        })
    }
}

/// Install the transactional trace feed on a reconciled local schema.
pub(crate) async fn install(pool: &PgPool) -> Result<(), sqlx::Error> {
    match probe(pool).await? {
        TraceFence::Ready => return Ok(()),
        TraceFence::Reject(reason) => return Err(sqlx::Error::Protocol(reason)),
        TraceFence::RunInstall => {}
    }
    let mut transaction = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *transaction)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SPAN_CHANGES_INSTALL_LOCK)
        .execute(&mut *transaction)
        .await?;
    // Probe 2 under the advisory lock at READ COMMITTED: the fresh statement
    // snapshot observes any concurrent installer that committed while we waited.
    match probe(&mut *transaction).await? {
        TraceFence::Ready => return transaction.rollback().await,
        TraceFence::Reject(reason) => {
            transaction.rollback().await?;
            return Err(sqlx::Error::Protocol(reason));
        }
        TraceFence::RunInstall => {}
    }
    sqlx::raw_sql("LOCK TABLE public.mastra_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *transaction)
        .await?;
    // Probe 3 immediately after the base writer lock and immediately before the
    // install SQL: a commit that landed between probe 2 and the lock is observed.
    match probe(&mut *transaction).await? {
        TraceFence::Ready => return transaction.rollback().await,
        TraceFence::Reject(reason) => {
            transaction.rollback().await?;
            return Err(sqlx::Error::Protocol(reason));
        }
        TraceFence::RunInstall => {}
    }
    sqlx::raw_sql(INSTALL_SQL)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

/// Run one catalog-only fence probe and classify the live schema.
async fn probe(executor: impl sqlx::PgExecutor<'_>) -> Result<TraceFence, sqlx::Error> {
    let row = sqlx::query(PROBE_SQL).fetch_one(executor).await?;
    let state = TraceProbeState::from_row(&row)?;
    Ok(decide_trace(&state))
}

/// Classify a decoded probe state into the fence outcome.
fn decide_trace(state: &TraceProbeState) -> TraceFence {
    if !state.base_present {
        return TraceFence::Reject(
            "mastra_ai_spans absent; trace-changes install fails closed".to_owned(),
        );
    }
    let trigger_present = state.tgtype.is_some();
    let func_present = state.prosrc.is_some();
    if !state.ledger_present && !state.outbox_present && (trigger_present || func_present) {
        return TraceFence::Reject(
            "trace trigger or function surviving with both change tables missing".to_owned(),
        );
    }
    if state.ledger_present && !state.outbox_present {
        return TraceFence::Reject(
            "trace outbox missing despite an existing migration ledger; restore the outbox to preserve issued cursors"
                .to_owned(),
        );
    }
    if state.outbox_present && !state.ledger_present {
        return TraceFence::Reject(
            "trace migration ledger missing despite an existing outbox; restore the ledger to preserve issued cursors"
                .to_owned(),
        );
    }
    // Pristine: no ledger, no outbox, no trigger, no function.
    if !state.ledger_present && !state.outbox_present && !trigger_present && !func_present {
        return TraceFence::RunInstall;
    }
    // From here both ledger and outbox exist.
    let v2_body = match compiled_function_body(INSTALL_SQL) {
        Some(body) => canonicalize(&body),
        None => {
            return TraceFence::Reject(
                "trace install SQL has no extractable trigger body".to_owned(),
            )
        }
    };
    let v1_body = canonicalize(TRACE_LEGACY_V1_FUNCTION_BODY);
    let prosrc_canon = state.prosrc.as_deref().map(canonicalize);
    match state.ledger_versions.as_slice() {
        [1, 2] => {
            if state.removed_present && trigger_sig_ok(state) && source_matches(prosrc_canon.as_deref(), &[v2_body]) {
                TraceFence::Ready
            } else {
                TraceFence::Reject(
                    "trace ledger at versions {1,2} but capture shape invalid".to_owned(),
                )
            }
        }
        [1] => {
            // Genuine legacy v1: accept the trusted v1 body or a pre-added
            // compatible v2 body; INSTALL_SQL completes v2 idempotently.
            if trigger_sig_ok(state) && source_matches(prosrc_canon.as_deref(), &[v1_body, v2_body]) {
                TraceFence::RunInstall
            } else {
                TraceFence::Reject(
                    "trace ledger at genuine v1 but capture shape invalid".to_owned(),
                )
            }
        }
        other => TraceFence::Reject(format!(
            "trace ledger version set {other:?} not allowed (expected {{1}} or {{1,2}})"
        )),
    }
}

/// Exact trigger signature required for a ready trace capture.
fn trigger_sig_ok(state: &TraceProbeState) -> bool {
    state.tgtype == Some(EXPECTED_TGTYPE)
        && state.tgenabled.as_deref() == Some("O")
        && state.no_update_of == Some(true)
        && state.no_when == Some(true)
        && state.no_args == Some(true)
        && state.func_oid_ok
}

/// Canonical prosrc matches one of the accepted compiled bodies.
fn source_matches(prosrc_canon: Option<&str>, accepted: &[String]) -> bool {
    match prosrc_canon {
        Some(body) => accepted.iter().any(|candidate| candidate == body),
        None => false,
    }
}
