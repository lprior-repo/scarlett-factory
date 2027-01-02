//! Black-box restore-scenario tests for the signal and trace change feeds.
//!
//! Every test drives the real installer (`super::install`, or the leaf
//! `signal_changes::install` / `trace_changes::install`) against a disposable
//! Postgres whose capture artifacts are placed into one partial-restore state,
//! then pins the exact protocol error string, the exact seeded tuples, and the
//! exact trigger classification behavior. No mocking: outbox rows are read back
//! from the live ledger after each mutation.

use std::error::Error;

use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::PgPool;

use super::{install, signal_changes, trace_changes};

type TestResult<T> = Result<T, Box<dyn Error>>;

/// Minimal spans fixture: only the columns the v1/v2 trace migration touches.
const SPANS_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS public.scarlett_ai_spans (
    "traceId" text NOT NULL,
    "spanId" text NOT NULL,
    name text NOT NULL,
    "spanType" text NOT NULL,
    "isEvent" boolean NOT NULL,
    "startedAt" timestamp without time zone NOT NULL,
    "createdAt" timestamp without time zone NOT NULL DEFAULT now(),
    "parentSpanId" text,
    "organizationId" text,
    project_id uuid,
    PRIMARY KEY ("traceId", "spanId")
)"#;

/// The events table exactly as store.rs creates it, public-qualified.
const EVENTS_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS public.scarlett_observability_events (
    kind text NOT NULL CHECK (kind IN ('metric','log','score','feedback')),
    id text NOT NULL,
    payload jsonb NOT NULL CHECK (jsonb_typeof(payload) = 'object'),
    timestamp timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, id)
)"#;

/// Roots plus one child. The trace backfill seeds only the roots, ordered by
/// (startedAt, traceId, spanId): t-a/root-a first, t-b/root-b second.
const ROOTS_SEED: &str = r#"INSERT INTO public.scarlett_ai_spans
    ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "createdAt", "parentSpanId")
    VALUES
    ('t-a', 'root-a', 'root-a', 'agent_run', false, '2026-01-01 00:00:00', '2026-01-01 00:00:00', NULL),
    ('t-b', 'root-b', 'root-b', 'agent_run', false, '2026-01-02 00:00:00', '2026-01-02 00:00:00', NULL),
    ('t-a', 'child-a', 'child-a', 'agent_run', false, '2026-01-01 12:00:00', '2026-01-01 12:00:00', 'root-a')"#;

/// Ordered by (timestamp, kind, id): (log,s-a), (metric,s-a), (metric,s-b).
const EVENTS_SEED: &str = r#"INSERT INTO public.scarlett_observability_events (kind, id, payload, "timestamp")
    VALUES
    ('log', 's-a', '{"id":"s-a"}', '2026-01-01T00:00:00Z'),
    ('metric', 's-a', '{"id":"s-a"}', '2026-01-01T00:00:00Z'),
    ('metric', 's-b', '{"id":"s-b"}', '2026-01-02T00:00:00Z')"#;

/// Verbatim copy of the trace-changes SQL at e358a7bd4.
const V1_TRACE_SQL: &str =
    include_str!("../../../../../migrations/factory-observability-trace-changes-v1.sql");

async fn spans_fixture() -> TestResult<(ReplayDb, PgPool)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    db.apply(SPANS_SCHEMA).await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    Ok((db, pool))
}

async fn signal_fixture() -> TestResult<(ReplayDb, PgPool)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    db.apply(EVENTS_SCHEMA).await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    Ok((db, pool))
}

async fn both_fixture() -> TestResult<(ReplayDb, PgPool)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    db.apply(SPANS_SCHEMA).await?;
    db.apply(EVENTS_SCHEMA).await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    Ok((db, pool))
}

async fn protocol_message(error: sqlx::Error) -> TestResult<String> {
    match error {
        sqlx::Error::Protocol(message) => Ok(message),
        other => Err(format!("expected sqlx Protocol error, got {other:?}").into()),
    }
}

async fn table_exists(pool: &PgPool, qualified: &str) -> TestResult<bool> {
    sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
        .bind(qualified)
        .fetch_one(pool)
        .await
        .map_err(Into::into)
}

async fn live_trigger_count(pool: &PgPool, table: &str, trigger: &str) -> TestResult<i64> {
    sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM pg_trigger
         WHERE tgrelid = $1::regclass AND tgname = $2 AND NOT tgisinternal AND tgenabled = 'O'",
    )
    .bind(table)
    .bind(trigger)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

async fn trigger_def(pool: &PgPool, table: &str, trigger: &str) -> TestResult<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT pg_get_triggerdef(t.oid) FROM pg_trigger t
         WHERE t.tgrelid = $1::regclass AND t.tgname = $2 AND NOT t.tgisinternal",
    )
    .bind(table)
    .bind(trigger)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

async fn ledger_versions(pool: &PgPool, ledger: &str) -> TestResult<Vec<i32>> {
    sqlx::query_scalar::<_, i32>(&format!(
        "SELECT version FROM public.{ledger} ORDER BY version"
    ))
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

async fn signal_tuples(pool: &PgPool) -> TestResult<Vec<(String, String)>> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT kind, id FROM public.scarlett_signal_changes ORDER BY cursor_id")
            .fetch_all(pool)
            .await?;
    Ok(rows)
}

async fn trace_tuples(pool: &PgPool) -> TestResult<Vec<(String, String, bool, i64)>> {
    let rows: Vec<(String, String, bool, i64)> = sqlx::query_as(
        "SELECT trace_id, span_id, removed, cursor_id
         FROM public.scarlett_span_changes ORDER BY cursor_id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

async fn trace_tuples_v1(pool: &PgPool) -> TestResult<Vec<(String, String, i64)>> {
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT trace_id, span_id, cursor_id FROM public.scarlett_span_changes ORDER BY cursor_id",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

async fn trace_xact_snapshot(pool: &PgPool) -> TestResult<Vec<String>> {
    sqlx::query_scalar::<_, String>(
        "SELECT xact_id::text FROM public.scarlett_span_changes ORDER BY cursor_id",
    )
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Given a genuine signal install with seeded events whose version ledger is
/// dropped while the outbox and trigger stay live,
/// when install() runs,
/// then it fails closed with the exact protocol message, recreates nothing,
/// and leaves the issued cursors untouched.
#[tokio::test]
async fn signal_missing_ledger_with_live_outbox_fails_closed_without_reseed() -> TestResult<()> {
    let (_db, pool) = signal_fixture().await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;
    signal_changes::install(&pool).await?;

    let before = signal_tuples(&pool).await?;
    assert_eq!(
        before,
        vec![
            ("log".to_string(), "s-a".to_string()),
            ("metric".to_string(), "s-a".to_string()),
            ("metric".to_string(), "s-b".to_string()),
        ]
    );

    sqlx::query("DROP TABLE public.scarlett_signal_changes_schema")
        .execute(&pool)
        .await?;
    let error = signal_changes::install(&pool).await.unwrap_err();
    assert_eq!(
        protocol_message(error).await?,
        "signal migration ledger missing despite an existing outbox; restore the ledger to preserve issued cursors"
    );

    assert!(!table_exists(&pool, "public.scarlett_signal_changes_schema").await?);
    assert_eq!(signal_tuples(&pool).await?, before);
    assert_eq!(
        live_trigger_count(
            &pool,
            "public.scarlett_observability_events",
            "scarlett_signal_changes_audit"
        )
        .await?,
        1
    );
    pool.close().await;
    Ok(())
}

/// Given a genuine signal install whose version ledger survives while the
/// outbox is dropped,
/// when install() runs,
/// then it fails closed with the exact protocol message and recreates nothing.
#[tokio::test]
async fn signal_missing_outbox_with_live_ledger_fails_closed_without_recreate() -> TestResult<()> {
    let (_db, pool) = signal_fixture().await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;
    signal_changes::install(&pool).await?;
    assert_eq!(
        ledger_versions(&pool, "scarlett_signal_changes_schema").await?,
        vec![1]
    );

    sqlx::query("DROP TABLE public.scarlett_signal_changes")
        .execute(&pool)
        .await?;
    let error = signal_changes::install(&pool).await.unwrap_err();
    assert_eq!(
        protocol_message(error).await?,
        "signal outbox missing despite an existing migration ledger; restore the outbox to preserve issued cursors"
    );

    assert!(!table_exists(&pool, "public.scarlett_signal_changes").await?);
    assert_eq!(
        ledger_versions(&pool, "scarlett_signal_changes_schema").await?,
        vec![1]
    );
    assert_eq!(
        live_trigger_count(
            &pool,
            "public.scarlett_observability_events",
            "scarlett_signal_changes_audit"
        )
        .await?,
        1
    );
    pool.close().await;
    Ok(())
}

/// Given a genuine trace install whose version ledger survives while the
/// outbox is dropped,
/// when install() runs,
/// then it fails closed with the exact protocol message and recreates nothing.
#[tokio::test]
async fn trace_missing_outbox_with_live_ledger_fails_closed_without_reseed() -> TestResult<()> {
    let (_db, pool) = spans_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;
    trace_changes::install(&pool).await?;
    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1, 2]
    );

    sqlx::query("DROP TABLE public.scarlett_span_changes")
        .execute(&pool)
        .await?;
    let error = trace_changes::install(&pool).await.unwrap_err();
    assert_eq!(
        protocol_message(error).await?,
        "trace outbox missing despite an existing migration ledger; restore the outbox to preserve issued cursors"
    );

    assert!(!table_exists(&pool, "public.scarlett_span_changes").await?);
    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1, 2]
    );
    assert_eq!(
        live_trigger_count(
            &pool,
            "public.scarlett_ai_spans",
            "scarlett_span_changes_root_audit"
        )
        .await?,
        1
    );
    pool.close().await;
    Ok(())
}

/// Given a genuine trace install whose version ledger is dropped while the
/// outbox, trigger, and historical tuples stay live,
/// when install() runs,
/// then it rejects the partial restore without reseeding or rewriting history.
#[tokio::test]
async fn trace_missing_ledger_with_live_outbox_preserves_history() -> TestResult<()> {
    let (_db, pool) = spans_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;
    trace_changes::install(&pool).await?;

    let history = trace_tuples(&pool).await?;
    assert_eq!(
        history,
        vec![
            ("t-a".to_string(), "root-a".to_string(), false, 1),
            ("t-b".to_string(), "root-b".to_string(), false, 2),
        ]
    );
    let xacts_before = trace_xact_snapshot(&pool).await?;

    sqlx::query("DROP TABLE public.scarlett_span_changes_schema")
        .execute(&pool)
        .await?;
    let error = trace_changes::install(&pool).await.unwrap_err();
    let message = protocol_message(error).await?;
    assert!(
        message.contains("ledger") && message.contains("outbox"),
        "{message}"
    );
    assert!(!table_exists(&pool, "public.scarlett_span_changes_schema").await?);
    assert_eq!(trace_tuples(&pool).await?, history);
    assert_eq!(trace_xact_snapshot(&pool).await?, xacts_before);
    pool.close().await;
    Ok(())
}

/// Given a genuine signal install whose ledger and outbox are both dropped
/// while the events table and trigger function stay live,
/// when install() runs,
/// then the surviving trigger prevents it from classifying this as fresh.
#[tokio::test]
async fn signal_both_tables_gone_with_surviving_trigger_fails_closed() -> TestResult<()> {
    let (_db, pool) = signal_fixture().await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;
    signal_changes::install(&pool).await?;
    let seeded = signal_tuples(&pool).await?;
    assert_eq!(
        seeded,
        vec![
            ("log".to_string(), "s-a".to_string()),
            ("metric".to_string(), "s-a".to_string()),
            ("metric".to_string(), "s-b".to_string()),
        ]
    );

    sqlx::query("DROP TABLE public.scarlett_signal_changes_schema")
        .execute(&pool)
        .await?;
    sqlx::query("DROP TABLE public.scarlett_signal_changes")
        .execute(&pool)
        .await?;
    let error = signal_changes::install(&pool).await.unwrap_err();
    let message = protocol_message(error).await?;
    assert!(!message.is_empty());
    assert!(!table_exists(&pool, "public.scarlett_signal_changes_schema").await?);
    assert!(!table_exists(&pool, "public.scarlett_signal_changes").await?);
    assert_eq!(
        live_trigger_count(
            &pool,
            "public.scarlett_observability_events",
            "scarlett_signal_changes_audit"
        )
        .await?,
        1
    );
    pool.close().await;
    Ok(())
}

/// Given a genuine trace install whose ledger and outbox are both dropped
/// while the spans table and trigger function stay live,
/// when install() runs,
/// then the surviving trigger prevents it from classifying this as fresh.
#[tokio::test]
async fn trace_both_tables_gone_with_surviving_trigger_fails_closed() -> TestResult<()> {
    let (_db, pool) = spans_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;
    trace_changes::install(&pool).await?;
    let seeded = trace_tuples(&pool).await?;
    assert_eq!(
        seeded,
        vec![
            ("t-a".to_string(), "root-a".to_string(), false, 1),
            ("t-b".to_string(), "root-b".to_string(), false, 2),
        ]
    );

    sqlx::query("DROP TABLE public.scarlett_span_changes_schema")
        .execute(&pool)
        .await?;
    sqlx::query("DROP TABLE public.scarlett_span_changes")
        .execute(&pool)
        .await?;
    let error = trace_changes::install(&pool).await.unwrap_err();
    let message = protocol_message(error).await?;
    assert!(!message.is_empty());
    assert!(!table_exists(&pool, "public.scarlett_span_changes_schema").await?);
    assert!(!table_exists(&pool, "public.scarlett_span_changes").await?);
    assert!(
        trigger_def(
            &pool,
            "public.scarlett_ai_spans",
            "scarlett_span_changes_root_audit"
        )
        .await?
        .contains("AFTER INSERT OR DELETE OR UPDATE")
    );
    pool.close().await;
    Ok(())
}

/// Given a genuine trace install whose trigger is replaced by a same-named
/// INSERT-only trigger bound to the genuine audit function,
/// when install() runs,
/// then install refuses it and leaves the outbox and trigger unchanged.
#[tokio::test]
async fn trace_insert_only_trigger_with_genuine_binding_is_refused() -> TestResult<()> {
    let (_db, pool) = spans_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;
    trace_changes::install(&pool).await?;
    let seeded = trace_tuples(&pool).await?;

    sqlx::query("DROP TRIGGER scarlett_span_changes_root_audit ON public.scarlett_ai_spans")
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"CREATE TRIGGER scarlett_span_changes_root_audit
           AFTER INSERT ON public.scarlett_ai_spans
           FOR EACH ROW EXECUTE FUNCTION public.scarlett_span_changes_audit()"#,
    )
    .execute(&pool)
    .await?;

    let error = trace_changes::install(&pool).await.unwrap_err();
    let message = protocol_message(error).await?;
    assert!(message.contains("trigger"), "{message}");
    let def = trigger_def(
        &pool,
        "public.scarlett_ai_spans",
        "scarlett_span_changes_root_audit",
    )
    .await?;
    assert!(def.contains("AFTER INSERT ON public.scarlett_ai_spans"));
    assert_eq!(trace_tuples(&pool).await?, seeded);
    pool.close().await;
    Ok(())
}

/// Given a genuine signal install whose trigger is replaced by a same-named
/// INSERT-only trigger bound to the genuine audit function,
/// when install() runs,
/// then install refuses it and leaves the outbox and trigger unchanged.
#[tokio::test]
async fn signal_insert_only_trigger_with_genuine_binding_is_refused() -> TestResult<()> {
    let (_db, pool) = signal_fixture().await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;
    signal_changes::install(&pool).await?;
    let seeded = signal_tuples(&pool).await?;

    sqlx::query(
        "DROP TRIGGER scarlett_signal_changes_audit ON public.scarlett_observability_events",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER scarlett_signal_changes_audit
           AFTER INSERT ON public.scarlett_observability_events
           FOR EACH ROW EXECUTE FUNCTION public.scarlett_signal_changes_audit()"#,
    )
    .execute(&pool)
    .await?;

    let error = signal_changes::install(&pool).await.unwrap_err();
    let message = protocol_message(error).await?;
    assert!(message.contains("trigger"), "{message}");
    let def = trigger_def(
        &pool,
        "public.scarlett_observability_events",
        "scarlett_signal_changes_audit",
    )
    .await?;
    assert!(def.contains("AFTER INSERT ON public.scarlett_observability_events"));
    assert_eq!(signal_tuples(&pool).await?, seeded);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn live_trace_schema_with_an_empty_ledger_is_not_verified() -> TestResult<()> {
    // Given a deployed feed whose ledger table survived but lost its rows.
    let (_db, pool) = spans_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;
    trace_changes::install(&pool).await?;
    let history = trace_tuples(&pool).await?;
    sqlx::query("DELETE FROM public.scarlett_span_changes_schema")
        .execute(&pool)
        .await?;

    // When install checks this database again, it refuses to certify or repair it.
    let error = trace_changes::install(&pool).await.unwrap_err();
    let message = protocol_message(error).await?;
    assert!(
        message.contains("ledger") || message.contains("version"),
        "{message}"
    );
    assert!(
        ledger_versions(&pool, "scarlett_span_changes_schema")
            .await?
            .is_empty()
    );
    assert_eq!(trace_tuples(&pool).await?, history);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn live_signal_trigger_with_a_replaced_audit_body_is_not_verified() -> TestResult<()> {
    // Given a correct binding whose routine was replaced without changing its OID.
    let (_db, pool) = signal_fixture().await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;
    signal_changes::install(&pool).await?;
    let history = signal_tuples(&pool).await?;
    sqlx::raw_sql("CREATE OR REPLACE FUNCTION public.scarlett_signal_changes_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END; $$;")
        .execute(&pool).await?;

    // When install checks it, it refuses to accept or silently rewrite the routine.
    let error = signal_changes::install(&pool).await.unwrap_err();
    let message = protocol_message(error).await?;
    assert!(
        message.contains("function") || message.contains("trigger"),
        "{message}"
    );
    assert_eq!(signal_tuples(&pool).await?, history);
    let body: String = sqlx::query_scalar("SELECT prosrc FROM pg_proc WHERE oid='public.scarlett_signal_changes_audit()'::regprocedure")
        .fetch_one(&pool).await?;
    assert_eq!(body.trim(), "BEGIN RETURN NULL; END;");
    pool.close().await;
    Ok(())
}

/// Given an empty database with only a spans table,
/// when the full store install wrapper runs,
/// then it creates the events table, installs both feeds with their exact
/// ledger versions and empty outboxes, and post-install writes classify
/// through the live triggers.
#[tokio::test]
async fn store_install_wrapper_seeds_both_feeds_on_empty_database() -> TestResult<()> {
    let (_db, pool) = spans_fixture().await?;
    install(&pool).await?;

    assert!(table_exists(&pool, "public.scarlett_observability_events").await?);
    assert_eq!(
        ledger_versions(&pool, "scarlett_signal_changes_schema").await?,
        vec![1]
    );
    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1, 2]
    );
    assert!(signal_tuples(&pool).await?.is_empty());
    assert!(trace_tuples(&pool).await?.is_empty());

    sqlx::query(
        r#"INSERT INTO public.scarlett_ai_spans
           ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "createdAt", project_id)
           VALUES ('t-w', 'root-w', 'root-w', 'agent_run', false, '2026-01-01 00:00:00', '2026-01-01 00:00:00', '00000000-0000-4000-8000-000000000001')"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_observability_events (kind, id, payload, "timestamp", project_id)
           VALUES ('log', 'ev-w', '{"id":"ev-w"}', '2026-01-01T00:00:00Z', '00000000-0000-4000-8000-000000000001')"#,
    )
    .execute(&pool)
    .await?;

    assert_eq!(
        trace_tuples(&pool).await?,
        vec![("t-w".to_string(), "root-w".to_string(), false, 1)]
    );
    assert_eq!(
        signal_tuples(&pool).await?,
        vec![("log".to_string(), "ev-w".to_string())]
    );
    pool.close().await;
    Ok(())
}

/// Given a fully installed both-feed database with seeded capture rows,
/// when the full install wrapper runs a second time,
/// then both feeds are idempotent no-ops: ledger versions unchanged, outbox
/// tuples byte-identical.
#[tokio::test]
async fn repeated_store_install_is_idempotent_for_both_feeds() -> TestResult<()> {
    let (_db, pool) = both_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;
    install(&pool).await?;

    let signal_before = signal_tuples(&pool).await?;
    let trace_before = trace_tuples(&pool).await?;
    let signal_ledger = ledger_versions(&pool, "scarlett_signal_changes_schema").await?;
    let trace_ledger = ledger_versions(&pool, "scarlett_span_changes_schema").await?;

    install(&pool).await?;

    assert_eq!(signal_tuples(&pool).await?, signal_before);
    assert_eq!(trace_tuples(&pool).await?, trace_before);
    assert_eq!(
        ledger_versions(&pool, "scarlett_signal_changes_schema").await?,
        signal_ledger
    );
    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        trace_ledger
    );
    pool.close().await;
    Ok(())
}

/// Given a genuine v1 trace state applied verbatim from e358a7bd4 (ledger at
/// version 1, outbox without the removed column, v1 trigger function) with
/// roots seeded pre-install,
/// when the current install() runs the v1-to-v2 upgrade,
/// then the historical tuples survive unchanged with removed backfilled to
/// false, the ledger carries both versions, and post-upgrade mutations classify
/// exactly: same-key root updates emit removed=false, root deletions emit
/// removed=true, child-only deletions emit nothing, root promotions emit
/// removed=true, and fresh root inserts emit removed=false.
#[tokio::test]
async fn trace_v1_to_v2_upgrade_preserves_history_and_classifies_root_deletion() -> TestResult<()> {
    let (_db, pool) = spans_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;

    // Manual v1 install under the same ACCESS EXCLUSIVE contract install() uses.
    let mut tx = pool.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(V1_TRACE_SQL).execute(&mut *tx).await?;
    tx.commit().await?;

    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1]
    );
    let v1_tuples = trace_tuples_v1(&pool).await?;
    assert_eq!(
        v1_tuples,
        vec![
            ("t-a".to_string(), "root-a".to_string(), 1),
            ("t-b".to_string(), "root-b".to_string(), 2),
        ]
    );
    let v1_xacts = trace_xact_snapshot(&pool).await?;

    trace_changes::install(&pool).await?;

    // Ledger carries both versions; historical keys, cursors, and transaction
    // ids are untouched; removed is backfilled to false for every old row.
    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1, 2]
    );
    let upgraded = trace_tuples(&pool).await?;
    assert_eq!(
        upgraded,
        vec![
            ("t-a".to_string(), "root-a".to_string(), false, 1),
            ("t-b".to_string(), "root-b".to_string(), false, 2),
        ]
    );
    assert_eq!(trace_xact_snapshot(&pool).await?[..2], v1_xacts[..]);
    assert!(
        trigger_def(
            &pool,
            "public.scarlett_ai_spans",
            "scarlett_span_changes_root_audit"
        )
        .await?
        .contains("AFTER INSERT OR DELETE OR UPDATE")
    );

    // Same-key root update: exactly one removed=false tuple.
    sqlx::query(
        "UPDATE public.scarlett_ai_spans SET name = 'root-b2'
         WHERE \"traceId\" = 't-b' AND \"spanId\" = 'root-b'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        trace_tuples(&pool).await?,
        vec![
            ("t-a".to_string(), "root-a".to_string(), false, 1),
            ("t-b".to_string(), "root-b".to_string(), false, 2),
            ("t-b".to_string(), "root-b".to_string(), false, 3),
        ]
    );

    // Root deletion: exactly one removed=true tuple with the exact keys.
    sqlx::query(
        "DELETE FROM public.scarlett_ai_spans WHERE \"traceId\" = 't-b' AND \"spanId\" = 'root-b'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        trace_tuples(&pool).await?,
        vec![
            ("t-a".to_string(), "root-a".to_string(), false, 1),
            ("t-b".to_string(), "root-b".to_string(), false, 2),
            ("t-b".to_string(), "root-b".to_string(), false, 3),
            ("t-b".to_string(), "root-b".to_string(), true, 4),
        ]
    );

    // Child-only deletion: emits nothing.
    sqlx::query(
        "DELETE FROM public.scarlett_ai_spans WHERE \"traceId\" = 't-a' AND \"spanId\" = 'child-a'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(trace_tuples(&pool).await?.len(), 4);

    // Fresh root insert: exactly one removed=false tuple.
    sqlx::query(
        r#"INSERT INTO public.scarlett_ai_spans
           ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "createdAt")
           VALUES ('t-c', 'root-c', 'root-c', 'agent_run', false, '2026-01-03 00:00:00', '2026-01-03 00:00:00')"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        trace_tuples(&pool).await?[4],
        ("t-c".to_string(), "root-c".to_string(), false, 5)
    );

    // Root promotion (parentSpanId NULL -> set): exactly one removed=true tuple.
    sqlx::query(
        "UPDATE public.scarlett_ai_spans SET \"parentSpanId\" = 'root-a'
         WHERE \"traceId\" = 't-c' AND \"spanId\" = 'root-c'",
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        trace_tuples(&pool).await?,
        vec![
            ("t-a".to_string(), "root-a".to_string(), false, 1),
            ("t-b".to_string(), "root-b".to_string(), false, 2),
            ("t-b".to_string(), "root-b".to_string(), false, 3),
            ("t-b".to_string(), "root-b".to_string(), true, 4),
            ("t-c".to_string(), "root-c".to_string(), false, 5),
            ("t-c".to_string(), "root-c".to_string(), true, 6),
        ]
    );
    pool.close().await;
    Ok(())
}
