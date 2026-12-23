use std::error::Error;
use std::time::{Duration, Instant};

use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::{Connection, PgPool};
use tokio::time::interval;

use super::{signal_changes, trace_changes};

type TestResult<T> = Result<T, Box<dyn Error>>;

const SPANS_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS public.scarlett_ai_spans (
    "traceId" text NOT NULL,
    "spanId" text NOT NULL,
    name text NOT NULL,
    "spanType" text NOT NULL,
    "isEvent" boolean NOT NULL,
    "startedAt" timestamp without time zone NOT NULL,
    "createdAt" timestamp without time zone DEFAULT now(),
    "parentSpanId" text,
    PRIMARY KEY ("traceId", "spanId")
)"#;

const EVENTS_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS public.scarlett_observability_events (
    kind text NOT NULL CHECK (kind IN ('metric','log','score','feedback')),
    id text NOT NULL,
    payload jsonb NOT NULL CHECK (jsonb_typeof(payload) = 'object'),
    timestamp timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (kind, id)
)"#;

const ROOTS_SEED: &str = r#"INSERT INTO public.scarlett_ai_spans
    ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "createdAt", "parentSpanId")
    VALUES
    ('t-a', 'root-a', 'root-a', 'agent_run', false, '2026-01-01 00:00:00', '2026-01-01 00:00:00', NULL),
    ('t-b', 'root-b', 'root-b', 'agent_run', false, '2026-01-02 00:00:00', '2026-01-02 00:00:00', NULL)"#;

const EVENTS_SEED: &str = r#"INSERT INTO public.scarlett_observability_events (kind, id, payload, "timestamp")
    VALUES
    ('log', 's-a', '{"id":"s-a"}', '2026-01-01T00:00:00Z'),
    ('metric', 's-b', '{"id":"s-b"}', '2026-01-02T00:00:00Z')"#;

const V1_TRACE_SQL: &str =
    include_str!("../../../../migrations/factory-observability-trace-changes-v1.sql");

async fn trace_fixture() -> TestResult<(ReplayDb, PgPool)> {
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

async fn protocol_message(error: sqlx::Error) -> TestResult<String> {
    match error {
        sqlx::Error::Protocol(message) => Ok(message),
        other => Err(format!("expected sqlx Protocol error, got {other:?}").into()),
    }
}

async fn signal_tuples(pool: &PgPool) -> TestResult<Vec<(String, String, i64)>> {
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT kind, id, cursor_id FROM public.scarlett_signal_changes ORDER BY cursor_id",
    )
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

async fn legacy_trace_tuples(pool: &PgPool) -> TestResult<Vec<(String, String, String, i64)>> {
    Ok(sqlx::query_as(
        "SELECT xact_id::text, trace_id, span_id, cursor_id
         FROM public.scarlett_span_changes ORDER BY xact_id, cursor_id",
    )
    .fetch_all(pool)
    .await?)
}

async fn ledger_versions(pool: &PgPool, ledger: &str) -> TestResult<Vec<i64>> {
    sqlx::query_scalar::<_, i64>(&format!(
        "SELECT version::bigint FROM public.{ledger} ORDER BY version"
    ))
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

async fn trigger_enabled_count(pool: &PgPool, table: &str, trigger: &str) -> TestResult<i64> {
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

async fn wait_for_blocker(pool: &PgPool, waiter: i32, blocker: i32) -> TestResult<()> {
    let mut ticks = interval(Duration::from_millis(20));
    for _ in 0..200 {
        ticks.tick().await;
        let blocked: bool = sqlx::query_scalar("SELECT $1 = ANY(pg_blocking_pids($2))")
            .bind(blocker)
            .bind(waiter)
            .fetch_one(pool)
            .await?;
        if blocked {
            return Ok(());
        }
    }
    Err(format!("backend {waiter} did not block on {blocker}").into())
}

#[tokio::test]
async fn signal_text_version_column_is_explicit_malformed() -> TestResult<()> {
    let (_db, pool) = signal_fixture().await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;
    signal_changes::install(&pool).await?;
    let before = signal_tuples(&pool).await?;
    sqlx::query(
        "ALTER TABLE public.scarlett_signal_changes_schema
         ALTER COLUMN version TYPE text USING version::text",
    )
    .execute(&pool)
    .await?;
    let error = signal_changes::install(&pool)
        .await
        .expect_err("malformed ledger must fail closed");
    assert_eq!(
        protocol_message(error).await?,
        "signal ledger version column is text; expected an integer version column"
    );
    assert_eq!(signal_tuples(&pool).await?, before);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn signal_missing_version_column_is_explicit_malformed() -> TestResult<()> {
    let (_db, pool) = signal_fixture().await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;
    signal_changes::install(&pool).await?;
    let before = signal_tuples(&pool).await?;
    sqlx::query("ALTER TABLE public.scarlett_signal_changes_schema DROP COLUMN version")
        .execute(&pool)
        .await?;
    let error = signal_changes::install(&pool)
        .await
        .expect_err("missing version column must fail closed");
    assert_eq!(
        protocol_message(error).await?,
        "signal ledger public.scarlett_signal_changes_schema has no version column; restore the versioned ledger schema to preserve issued cursors"
    );
    assert_eq!(signal_tuples(&pool).await?, before);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn signal_busy_ledger_refuses_bounded_then_succeeds() -> TestResult<()> {
    let (db, pool) = signal_fixture().await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;
    signal_changes::install(&pool).await?;
    let before = signal_tuples(&pool).await?;

    let mut blocker = sqlx::PgConnection::connect(&db.url()).await?;
    let mut blocker_tx = blocker.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_signal_changes_schema IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker_tx)
        .await?;

    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(15), signal_changes::install(&pool))
        .await
        .map_err(|_| "readiness check was not bounded")?;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(4),
        "busy refusal returned in {elapsed:?} without waiting out the bound"
    );
    assert!(
        elapsed < Duration::from_secs(12),
        "busy refusal took {elapsed:?}"
    );
    assert_eq!(
        protocol_message(result.expect_err("locked ledger must refuse the fast path")).await?,
        "signal feed readiness ledger lock is busy: a writer or restore holds a required relation lock; retry after it commits"
    );
    assert_eq!(signal_tuples(&pool).await?, before);

    blocker_tx.commit().await?;
    signal_changes::install(&pool).await?;
    assert_eq!(signal_tuples(&pool).await?, before);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn signal_bigint_version_column_stays_ready() -> TestResult<()> {
    let (_db, pool) = signal_fixture().await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;
    signal_changes::install(&pool).await?;
    let before = signal_tuples(&pool).await?;
    sqlx::query(
        "ALTER TABLE public.scarlett_signal_changes_schema
         ALTER COLUMN version TYPE bigint USING version::bigint",
    )
    .execute(&pool)
    .await?;
    signal_changes::install(&pool).await?;
    assert_eq!(signal_tuples(&pool).await?, before);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn trace_split_catalog_ledger_states_refuse_from_one_snapshot() -> TestResult<()> {
    let (db, pool) = trace_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;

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
    let before = legacy_trace_tuples(&pool).await?;

    let install_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&db.url())
        .await?;
    let installer_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&install_pool)
        .await?;
    let mut restore_conn = sqlx::PgConnection::connect(&db.url()).await?;
    let mut restore = restore_conn.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *restore)
        .await?;
    let restore_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *restore)
        .await?;

    let (result, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::try_join!(
            async { Ok::<_, Box<dyn Error>>(trace_changes::install(&install_pool).await) },
            async {
                wait_for_blocker(&pool, installer_pid, restore_pid).await?;
                sqlx::query("ALTER TABLE public.scarlett_ai_spans DISABLE TRIGGER scarlett_span_changes_root_audit")
                    .execute(&mut *restore)
                    .await?;
                restore.commit().await?;
                Ok(())
            }
        )
    })
    .await??;
    let result = result.expect_err("disabled trigger plus ledger [1] must refuse");
    assert_eq!(
        protocol_message(result).await?,
        "trace ledger [1] has an invalid capture trigger, function, or outbox shape"
    );
    install_pool.close().await;
    assert_eq!(
        trigger_enabled_count(
            &pool,
            "public.scarlett_ai_spans",
            "scarlett_span_changes_root_audit"
        )
        .await?,
        0
    );
    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1]
    );
    assert_eq!(legacy_trace_tuples(&pool).await?, before);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn advisory_busy_refuses_bounded_then_succeeds() -> TestResult<()> {
    let (db, pool) = signal_fixture().await?;
    sqlx::query(EVENTS_SEED).execute(&pool).await?;

    let mut blocker = sqlx::PgConnection::connect(&db.url()).await?;
    let mut blocker_tx = blocker.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(7_214_013_109)")
        .execute(&mut *blocker_tx)
        .await?;

    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(15), signal_changes::install(&pool))
        .await
        .map_err(|_| "advisory wait was not bounded")?;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(4),
        "busy refusal returned in {elapsed:?} without waiting out the bound"
    );
    assert!(
        elapsed < Duration::from_secs(12),
        "busy refusal took {elapsed:?}"
    );
    assert_eq!(
        protocol_message(result.expect_err("held advisory lock must defer installation")).await?,
        "signal feed readiness feed advisory lock is busy: a writer or restore holds a required relation lock; retry after it commits"
    );
    let outbox_absent: bool =
        sqlx::query_scalar("SELECT to_regclass('public.scarlett_signal_changes') IS NULL")
            .fetch_one(&pool)
            .await?;
    assert!(outbox_absent);

    blocker_tx.commit().await?;
    signal_changes::install(&pool).await?;
    assert_eq!(signal_tuples(&pool).await?.len(), 2);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn presence_drift_behind_base_lock_refuses_explicitly() -> TestResult<()> {
    let (db, pool) = trace_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;

    let install_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&db.url())
        .await?;
    let installer_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&install_pool)
        .await?;
    let mut restore_conn = sqlx::PgConnection::connect(&db.url()).await?;
    let mut restore = restore_conn.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *restore)
        .await?;
    let restore_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *restore)
        .await?;

    let (result, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::try_join!(
            async { Ok::<_, Box<dyn Error>>(trace_changes::install(&install_pool).await) },
            async {
                wait_for_blocker(&pool, installer_pid, restore_pid).await?;
                sqlx::raw_sql(
                    "CREATE TABLE public.scarlett_span_changes_schema (version text PRIMARY KEY);
                     INSERT INTO public.scarlett_span_changes_schema VALUES ('1');
                     CREATE TABLE public.scarlett_span_changes (
                         trace_id text NOT NULL,
                         span_id text NOT NULL,
                         removed boolean NOT NULL DEFAULT false,
                         cursor_id bigint NOT NULL
                     );",
                )
                .execute(&mut *restore)
                .await?;
                restore.commit().await?;
                Ok(())
            }
        )
    })
    .await??;
    let result = result.expect_err("text-versioned ledger created behind the lock must refuse");
    install_pool.close().await;
    assert_eq!(
        protocol_message(result).await?,
        "trace ledger version column is text; expected an integer version column"
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT version FROM public.scarlett_span_changes_schema ORDER BY version"
        )
        .fetch_all(&pool)
        .await?,
        vec!["1".to_owned()]
    );
    let outbox_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_span_changes")
        .fetch_one(&pool)
        .await?;
    assert_eq!(outbox_rows, 0);
    assert_eq!(
        trigger_enabled_count(
            &pool,
            "public.scarlett_ai_spans",
            "scarlett_span_changes_root_audit"
        )
        .await?,
        0
    );
    pool.close().await;
    Ok(())
}
#[tokio::test]
async fn trace_outbox_dropped_behind_base_lock_fails_closed() -> TestResult<()> {
    let (db, pool) = trace_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(V1_TRACE_SQL).execute(&mut *tx).await?;
    tx.commit().await?;

    let install_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&db.url())
        .await?;
    let installer_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&install_pool)
        .await?;
    let mut restore_conn = sqlx::PgConnection::connect(&db.url()).await?;
    let mut restore = restore_conn.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *restore)
        .await?;
    let restore_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *restore)
        .await?;

    let (result, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::try_join!(
            async { Ok::<_, Box<dyn Error>>(trace_changes::install(&install_pool).await) },
            async {
                wait_for_blocker(&pool, installer_pid, restore_pid).await?;
                sqlx::query("DROP TABLE public.scarlett_span_changes")
                    .execute(&mut *restore)
                    .await?;
                restore.commit().await?;
                Ok(())
            }
        )
    })
    .await??;
    let result = result.expect_err("missing outbox must refuse");
    install_pool.close().await;
    assert_eq!(
        protocol_message(result).await?,
        "trace outbox missing despite an existing migration ledger; restore the outbox to preserve issued cursors"
    );
    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1]
    );
    let outbox: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('public.scarlett_span_changes')::text")
            .fetch_one(&pool)
            .await?;
    assert_eq!(outbox, None);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn trace_alias_shadow_column_cannot_forge_legacy_version() -> TestResult<()> {
    let (_db, pool) = trace_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;

    let mut tx = pool.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(V1_TRACE_SQL).execute(&mut *tx).await?;
    tx.commit().await?;
    trace_changes::install(&pool).await?;
    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1, 2]
    );

    sqlx::query("DELETE FROM public.scarlett_span_changes_schema WHERE version = 1")
        .execute(&pool)
        .await?;
    sqlx::query(
        "ALTER TABLE public.scarlett_span_changes_schema
         ADD COLUMN l jsonb NOT NULL DEFAULT '{}'::jsonb",
    )
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE public.scarlett_span_changes_schema SET l = '{\"version\":1}'::jsonb")
        .execute(&pool)
        .await?;

    let roots_before =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_ai_spans")
            .fetch_one(&pool)
            .await?;
    let error = trace_changes::install(&pool)
        .await
        .expect_err("actual [2] ledger must refuse, not downgrade to Legacy [1]");
    assert_eq!(
        protocol_message(error).await?,
        "trace ledger version set [2] is not supported"
    );
    let roots_after = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_ai_spans")
        .fetch_one(&pool)
        .await?;
    assert_eq!(roots_after, roots_before, "no reseed may run");
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn trace_same_name_ledger_replacement_trips_identity_fence() -> TestResult<()> {
    let (db, pool) = trace_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;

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
    let roots_before =
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_ai_spans")
            .fetch_one(&pool)
            .await?;

    let install_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&db.url())
        .await?;
    let installer_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&install_pool)
        .await?;
    let mut restore_conn = sqlx::PgConnection::connect(&db.url()).await?;
    let mut restore = restore_conn.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_span_changes IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *restore)
        .await?;
    let restore_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *restore)
        .await?;

    let (result, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::try_join!(
            async { Ok::<_, Box<dyn Error>>(trace_changes::install(&install_pool).await) },
            async {
                wait_for_blocker(&pool, installer_pid, restore_pid).await?;
                sqlx::query("ALTER TABLE public.scarlett_span_changes_schema RENAME TO scarlett_span_changes_schema_old")
                    .execute(&mut *restore)
                    .await?;
                sqlx::query(
                    "CREATE TABLE public.scarlett_span_changes_schema (
                        version      integer PRIMARY KEY,
                        installed_at timestamptz NOT NULL DEFAULT now()
                    )",
                )
                .execute(&mut *restore)
                .await?;
                sqlx::query("INSERT INTO public.scarlett_span_changes_schema (version) VALUES (1)")
                    .execute(&mut *restore)
                    .await?;
                restore.commit().await?;
                Ok(())
            }
        )
    })
    .await??;
    let result = result.expect_err("same-name ledger replacement must refuse via identity fence");
    assert_eq!(
        protocol_message(result).await?,
        "trace feed relation identity changed under the held locks (a same-name replacement re-resolved to a different relation than the one locked); refuse startup"
    );
    install_pool.close().await;

    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1]
    );
    assert_eq!(
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT to_regclass('public.scarlett_span_changes_schema_old')::text"
        )
        .fetch_one(&pool)
        .await?,
        Some("scarlett_span_changes_schema_old".to_owned())
    );
    assert_eq!(
        trigger_enabled_count(
            &pool,
            "public.scarlett_ai_spans",
            "scarlett_span_changes_root_audit"
        )
        .await?,
        1
    );
    let roots_after = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.scarlett_ai_spans")
        .fetch_one(&pool)
        .await?;
    assert_eq!(roots_after, roots_before, "no reseed may run");
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn ready_trace_does_not_wait_for_an_exclusive_base_lock() -> TestResult<()> {
    let (db, pool) = trace_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;
    trace_changes::install(&pool).await?;
    let before = trace_tuples(&pool).await?;
    let mut blocker = sqlx::PgConnection::connect(&db.url()).await?;
    let mut tx = blocker.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    tokio::time::timeout(Duration::from_secs(3), trace_changes::install(&pool)).await??;
    tx.rollback().await?;
    assert_eq!(trace_tuples(&pool).await?, before);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn trace_v1_upgrade_then_reinstall_is_ready_and_preserves_tuples() -> TestResult<()> {
    let (_db, pool) = trace_fixture().await?;
    sqlx::query(ROOTS_SEED).execute(&pool).await?;

    let mut tx = pool.begin().await?;
    sqlx::query("LOCK TABLE public.scarlett_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(V1_TRACE_SQL).execute(&mut *tx).await?;
    tx.commit().await?;

    trace_changes::install(&pool).await?;
    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1, 2]
    );
    let before = trace_tuples(&pool).await?;

    trace_changes::install(&pool).await?;
    assert_eq!(
        ledger_versions(&pool, "scarlett_span_changes_schema").await?,
        vec![1, 2]
    );
    assert_eq!(
        trace_tuples(&pool).await?,
        before,
        "reinstall after the v1-to-v2 upgrade must take the Ready fast path and leave tuples untouched"
    );
    pool.close().await;
    Ok(())
}
