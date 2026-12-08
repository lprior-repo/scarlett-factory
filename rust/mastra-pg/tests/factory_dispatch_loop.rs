//! Boot and wake-during-cycle behavior of the Factory dispatch loop against a real PostgreSQL server.
//!
//! Run with `SCARLETT_PG_TEST_URL=postgres://user:pass@127.0.0.1:PORT/db cargo test -- --ignored`.
//! Each test creates its own schema, so tests can share one disposable database.

#[allow(dead_code)]
mod support;

use mastra_contracts::factory_dispatch_policy::IDLE_RECHECK_MS;
use mastra_contracts::factory_dispatch_wake::{DispatchLoop, WakeAction};
use mastra_pg::factory_dispatch_loop::run_loop;
use std::error::Error;
use support::factory_schema::{drop_factory_schema, fresh_factory_pool};

type TestResult = Result<(), Box<dyn Error>>;

const T0: i64 = 1_800_000_000_000;
const LEASE: i64 = 30_000;

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn boot_wake_on_empty_queue_runs_one_cycle_then_idles() -> TestResult {
    let Some((pool, schema)) = fresh_factory_pool("loop-boot").await? else {
        return Ok(());
    };
    let mut state = DispatchLoop::default();
    state.start();
    assert_eq!(state.wake(), WakeAction::StartCycle);

    let run = run_loop(&pool, &mut state, "replica-a", T0, LEASE, |_| false).await?;

    assert_eq!(run.cycles.len(), 1, "the start wake runs exactly one cycle");
    assert!(!run.cycles[0].busy);
    assert_eq!(run.next_delay_ms, IDLE_RECHECK_MS);
    drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn wake_during_a_cycle_runs_one_more_and_later_wakes_start_fresh() -> TestResult {
    let Some((pool, schema)) = fresh_factory_pool("loop-wake-once").await? else {
        return Ok(());
    };
    let mut state = DispatchLoop::default();
    state.start();
    assert_eq!(state.wake(), WakeAction::StartCycle);

    let run = run_loop(&pool, &mut state, "replica-a", T0, LEASE, |n| n == 0).await?;
    assert_eq!(
        run.cycles.len(),
        2,
        "a wake during cycle 0 runs cycle 1 once"
    );

    assert_eq!(
        state.wake(),
        WakeAction::StartCycle,
        "after the loop idles, a new wake must start a cycle rather than be lost"
    );
    drop_factory_schema(pool, &schema).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL via SCARLETT_PG_TEST_URL"]
async fn repeated_wakes_during_cycles_coalesce_into_one_run_each() -> TestResult {
    let Some((pool, schema)) = fresh_factory_pool("loop-wake-many").await? else {
        return Ok(());
    };
    let mut state = DispatchLoop::default();
    state.start();
    assert_eq!(state.wake(), WakeAction::StartCycle);
    assert_eq!(
        state.wake(),
        WakeAction::Coalesced,
        "a second wake before the loop runs coalesces"
    );

    let run = run_loop(&pool, &mut state, "replica-a", T0, LEASE, |n| n < 2).await?;
    assert_eq!(
        run.cycles.len(),
        3,
        "each wake during a cycle adds exactly one more cycle"
    );
    drop_factory_schema(pool, &schema).await
}
