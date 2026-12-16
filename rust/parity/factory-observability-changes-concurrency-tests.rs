use std::error::Error;
use std::time::Duration;

use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::sync::oneshot;
use tokio::time::{interval, timeout};

use super::trace_changes;

type TestResult<T> = Result<T, Box<dyn Error>>;

const SEED_ROOTS: &str = r#"INSERT INTO public.mastra_ai_spans
    ("traceId", "spanId", "parentSpanId", name, "spanType", "isEvent", "startedAt", "createdAt")
    VALUES ('later', 'root', NULL, 'root', 'agent_run', false, '2026-01-02', '2026-01-02'),
           ('earlier', 'root', NULL, 'root', 'agent_run', false, '2026-01-01', '2026-01-01'),
           ('earlier', 'child', 'root', 'child', 'agent_run', false, '2026-01-01', '2026-01-01')"#;

struct Waiters {
    writer: i32,
    first: i32,
    second: i32,
    reader: i32,
}

async fn repeatable_read_pool(db: &ReplayDb) -> TestResult<(PgPool, i32)> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&db.url())
        .await?;
    let mut connection = pool.acquire().await?;
    sqlx::query("SET default_transaction_isolation = 'repeatable read'")
        .execute(&mut *connection)
        .await?;
    let isolation = sqlx::query_scalar::<_, String>("SHOW transaction_isolation")
        .fetch_one(&mut *connection)
        .await?;
    assert_eq!(isolation, "repeatable read");
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *connection)
        .await?;
    drop(connection);
    Ok((pool, pid))
}

async fn wait_for_blocker(pool: &PgPool, waiter: i32, blocker: i32) -> TestResult<()> {
    let mut ticks = interval(Duration::from_millis(20));
    for _ in 0..100 {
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

fn signal(sender: oneshot::Sender<()>) -> TestResult<()> {
    sender
        .send(())
        .map_err(|()| "lock-test peer stopped".into())
}

async fn release_writer(
    pool: &PgPool,
    writer: Transaction<'_, Postgres>,
    pids: Waiters,
    start_second: oneshot::Sender<()>,
    start_reader: oneshot::Sender<()>,
) -> TestResult<()> {
    wait_for_blocker(pool, pids.first, pids.writer).await?;
    signal(start_second)?;
    wait_for_blocker(pool, pids.second, pids.first).await?;
    signal(start_reader)?;
    wait_for_blocker(pool, pids.reader, pids.first).await?;
    writer.commit().await?;
    Ok(())
}

async fn concurrent_install(db: &ReplayDb, pool: &PgPool) -> TestResult<()> {
    let mut writer = pool.begin().await?;
    sqlx::query(SEED_ROOTS).execute(&mut *writer).await?;
    let (first, a) = repeatable_read_pool(db).await?;
    let (second, b) = repeatable_read_pool(db).await?;
    let mut reader = pool.begin().await?;
    let pid = "SELECT pg_backend_pid()";
    let pids = Waiters {
        writer: sqlx::query_scalar(pid).fetch_one(&mut *writer).await?,
        first: a,
        second: b,
        reader: sqlx::query_scalar(pid).fetch_one(&mut *reader).await?,
    };
    let (start_second, second_go) = oneshot::channel();
    let (start_reader, reader_go) = oneshot::channel();
    tokio::try_join!(
        release_writer(pool, writer, pids, start_second, start_reader),
        async {
            trace_changes::install(&first)
                .await
                .map_err(Box::<dyn Error>::from)
        },
        async {
            second_go.await?;
            trace_changes::install(&second).await?;
            Ok(())
        },
        async {
            reader_go.await?;
            // Acquire behind the first installer's queued ACCESS EXCLUSIVE so
            // the orchestrator can confirm the queue order, then release at
            // once. Gating the release on the second installer's completion
            // deadlocks: the first installer holds the advisory lock while
            // queued behind this AS lock, the second installer blocks on that
            // advisory lock, and the first installer never reaches its
            // migration until this lock drops.
            sqlx::query("LOCK TABLE public.mastra_ai_spans IN ACCESS SHARE MODE")
                .execute(&mut *reader)
                .await?;
            Ok(reader.rollback().await?)
        },
    )?;
    Ok(())
}

#[tokio::test]
async fn concurrent_trace_installers_seed_once_without_second_writer_lock() -> TestResult<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&db.url())
        .await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;

    timeout(Duration::from_secs(10), concurrent_install(&db, &pool)).await??;

    let markers =
        "SELECT trace_id, span_id, removed FROM public.scarlett_span_changes ORDER BY cursor_id";
    let seeded: Vec<(String, String, bool)> = sqlx::query_as(markers).fetch_all(&pool).await?;
    let root = |trace: &str| (trace.to_owned(), "root".to_owned(), false);
    assert_eq!(seeded, [root("earlier"), root("later")]);
    let versions: Vec<i32> = sqlx::query_scalar(
        "SELECT version FROM public.scarlett_span_changes_schema ORDER BY version",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(versions, [1, 2]);
    sqlx::query("UPDATE public.mastra_ai_spans SET name='updated' WHERE \"traceId\"='later' AND \"spanId\"='root'")
        .execute(&pool)
        .await?;
    let after: Vec<(String, String, bool)> = sqlx::query_as(markers).fetch_all(&pool).await?;
    assert_eq!(after, [root("earlier"), root("later"), root("later")]);
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn trace_install_refuses_partial_restore_while_waiting_for_the_base_lock() -> TestResult<()> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&db.url())
        .await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let mut restore = pool.begin().await?;
    sqlx::query("LOCK TABLE public.mastra_ai_spans IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *restore)
        .await?;
    let restore_pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *restore)
        .await?;
    let (installer, installer_pid) = repeatable_read_pool(&db).await?;

    let (result, ()) = timeout(Duration::from_secs(10), async {
        tokio::try_join!(
            async { Ok::<_, Box<dyn Error>>(trace_changes::install(&installer).await) },
            async {
                wait_for_blocker(&pool, installer_pid, restore_pid).await?;
                sqlx::raw_sql("CREATE TABLE public.scarlett_span_changes_schema (version integer PRIMARY KEY); \
                               INSERT INTO public.scarlett_span_changes_schema VALUES (1)")
                    .execute(&mut *restore)
                    .await?;
                restore.commit().await?;
                Ok(())
            }
        )
    }).await??;

    match result {
        Err(sqlx::Error::Protocol(message)) => {
            assert!(message.contains("outbox"), "{message}");
        }
        other => return Err(format!("expected outbox recovery error, got {other:?}").into()),
    }
    let versions: Vec<i32> =
        sqlx::query_scalar("SELECT version FROM public.scarlett_span_changes_schema")
            .fetch_all(&pool)
            .await?;
    assert_eq!(versions, [1]);
    let outbox: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('public.scarlett_span_changes')::text")
            .fetch_one(&pool)
            .await?;
    assert_eq!(outbox, None);
    installer.close().await;
    pool.close().await;
    Ok(())
}
