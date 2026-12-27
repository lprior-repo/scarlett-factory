use std::error::Error;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};

use scarlett_runtime::pg::controller_turn_budget::ensure_schema;
use scarlett_runtime::pg::memory_threads::{NewMemoryThread, save_thread};
use scarlett_runtime::turn::controller_turn::{AsyncRowSink, RequestBudget};
use scarlett_runtime::turn_pg::scope::{RunFence, TurnStoreScope};
use scarlett_runtime::turn_pg::sink::PgTurnRowSink;
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
    raw_sql,
};

const DDL: &str = include_str!("../pg/fixtures/memory_threads_ddl.sql");

const THREAD_ID: &str = "live-http-thread";
const RESOURCE_ID: &str = "local";
const THREAD_BASELINE: &str = "2026-12-08T00:00:00.000Z";

static DB_SEQ: AtomicUsize = AtomicUsize::new(0);

fn admin_url() -> Result<String, Box<dyn Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL").unwrap_or_default();
    assert!(
        !url.is_empty(),
        "SCARLETT_PG_TEST_URL must name a disposable local PostgreSQL lab"
    );
    let options = PgConnectOptions::from_str(&url)?;
    let host = options.get_host();
    assert!(
        host == "127.0.0.1" || host == "localhost",
        "SCARLETT_PG_TEST_URL must be a local disposable lab, got {url}"
    );
    Ok(url)
}

async fn fresh_pool() -> Result<PgPool, Box<dyn Error>> {
    let url = admin_url()?;
    let (base, _) = url
        .rsplit_once('/')
        .ok_or("SCARLETT_PG_TEST_URL must be a postgres URL")?;
    let database = format!(
        "adapter_turn_{}_{}",
        std::process::id(),
        DB_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await?;
    sqlx::query(&format!("CREATE DATABASE \"{database}\""))
        .execute(&admin)
        .await?;
    drop(admin);
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&format!("{base}/{database}"))
        .await?;
    raw_sql(DDL).execute(&pool).await?;
    ensure_schema(&pool).await?;
    Ok(pool)
}

async fn seed_thread(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<(), Box<dyn Error>> {
    save_thread(
        pool,
        NewMemoryThread {
            id: thread_id,
            resource_id,
            title: "",
            metadata: None,
            created_at: THREAD_BASELINE,
            updated_at: THREAD_BASELINE,
        },
        None,
    )
    .await?;
    Ok(())
}

async fn seed_fence(
    pool: &PgPool,
    run_id: &str,
    generation: i64,
    owner_id: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_memory_run_fences ("runId", generation, "ownerId")
           VALUES ($1, $2, $3)"#,
    )
    .bind(run_id)
    .bind(generation)
    .bind(owner_id)
    .execute(pool)
    .await?;
    Ok(())
}

type Reservation = Result<Option<RequestBudget>, String>;

fn budget(tokens: usize, rounds: usize) -> RequestBudget {
    RequestBudget {
        remaining_tokens: tokens,
        remaining_rounds: rounds,
    }
}

fn granted(tokens: usize, rounds: usize) -> Reservation {
    Ok(Some(budget(tokens, rounds)))
}

/// Reserves each provider request on one sink, keeping the same durable sink
/// state across calls through the async interface.
async fn reserve_in_lane(
    pool: PgPool,
    scope: TurnStoreScope,
    fence: Option<RunFence>,
    reservations: Vec<(&'static str, RequestBudget, usize)>,
) -> Vec<Reservation> {
    let sink = PgTurnRowSink::new(pool, scope);
    let mut sink = match fence {
        Some(fence) => sink.with_fence(fence),
        None => sink,
    };
    let mut results = Vec::with_capacity(reservations.len());
    for (turn, current, tokens) in reservations {
        results.push(
            sink.reserve_request(turn, current, tokens)
                .await
                .map_err(|error| error.0),
        );
    }
    results
}

async fn budget_rows(pool: &PgPool) -> Result<i64, Box<dyn Error>> {
    let rows = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_controller_turn_budgets")
        .fetch_one(pool)
        .await?;
    Ok(rows)
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_sink_budget_resumes_after_a_restart_and_exhaustion_is_none()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);

    let first_process = reserve_in_lane(
        pool.clone(),
        scope.clone(),
        None,
        vec![
            ("turn-1", budget(1_000, 3), 100),
            ("turn-1", budget(900, 2), 100),
        ],
    )
    .await;
    assert_eq!(first_process, vec![granted(900, 2), granted(800, 1)]);

    // The first process is gone. Its replacement builds a new sink and starts
    // from the full allowance in memory, but storage still holds one round.
    let full = budget(131_072, 50);
    let resumed = reserve_in_lane(
        pool.clone(),
        scope.clone(),
        None,
        vec![
            ("turn-1", full, 100),
            ("turn-1", full, 1),
            ("turn-2", budget(500, 2), 10),
        ],
    )
    .await;
    assert_eq!(
        resumed,
        vec![granted(700, 0), Ok(None), granted(490, 1)],
        "rounds run out with tokens left, and another turn keeps its own allowance"
    );
    assert_eq!(budget_rows(&pool).await?, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_sink_concurrent_budget_reservations_are_durably_accounted()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);
    let opening = budget(100, 1);
    let first = reserve_in_lane(
        pool.clone(),
        scope.clone(),
        None,
        vec![("turn-race", opening, 100)],
    );
    let second = reserve_in_lane(
        pool.clone(),
        scope.clone(),
        None,
        vec![("turn-race", opening, 100)],
    );
    let (first, second) = tokio::join!(first, second);
    let outcomes: Vec<_> = first.into_iter().chain(second).collect();
    assert_eq!(outcomes.len(), 2);
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| matches!(result, Ok(Some(remaining)) if *remaining == budget(0, 0)))
            .count(),
        1,
        "exactly one caller may spend the final request"
    );
    assert_eq!(
        outcomes
            .iter()
            .filter(|result| matches!(result, Ok(None)))
            .count(),
        1,
        "the other caller must observe the durable exhausted budget"
    );
    assert_eq!(budget_rows(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires the in-process disposable PostgreSQL lab"]
async fn scoped_turn_sink_budget_honours_the_run_fence_and_the_thread_scope()
-> Result<(), Box<dyn Error>> {
    let pool = fresh_pool().await?;
    seed_thread(&pool, THREAD_ID, RESOURCE_ID).await?;
    seed_fence(&pool, "run-1", 5, "owner-a").await?;
    let scope = TurnStoreScope::new(THREAD_ID, RESOURCE_ID);

    let stale = reserve_in_lane(
        pool.clone(),
        scope.clone(),
        Some(RunFence::new("run-1", 4, "owner-a")),
        vec![("turn-1", budget(1_000, 3), 100)],
    )
    .await;
    let [Err(message)] = stale.as_slice() else {
        return Err(format!("expected one fence refusal, got {stale:?}").into());
    };
    assert_eq!(
        message,
        "Rejected reserveTurnRequest for run run-1: generation 4 held by owner-a is no longer the run's current claim."
    );
    assert_eq!(
        budget_rows(&pool).await?,
        0,
        "a fence refusal must not open a budget"
    );

    let foreign = reserve_in_lane(
        pool.clone(),
        TurnStoreScope::new(THREAD_ID, "other-resource"),
        Some(RunFence::new("run-1", 5, "owner-a")),
        vec![("turn-1", budget(1_000, 3), 100)],
    )
    .await;
    let [Err(message)] = foreign.as_slice() else {
        return Err(format!("expected one scope refusal, got {foreign:?}").into());
    };
    assert!(
        message.contains("not found in resource other-resource"),
        "unexpected refusal: {message}"
    );
    assert_eq!(budget_rows(&pool).await?, 0);

    let current = reserve_in_lane(
        pool.clone(),
        scope,
        Some(RunFence::new("run-1", 5, "owner-a")),
        vec![("turn-1", budget(1_000, 3), 100)],
    )
    .await;
    assert_eq!(current, vec![granted(900, 2)]);
    Ok(())
}
