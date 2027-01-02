#[allow(dead_code)]
#[path = "support/mod.rs"]
mod support;

use scarlett_core::contracts::factory_dispatch_policy::IDLE_RECHECK_MS;
use scarlett_core::contracts::factory_dispatch_wake::{DispatchLoop, WakeAction};
#[path = "dispatch_replay.rs"]
mod replay;
use replay::run_loop;
use std::error::Error;
use support::factory_schema::{drop_factory_schema, fresh_factory_pool};

type TestResult = Result<(), Box<dyn Error>>;

const T0: i64 = 1_800_000_000_000;
const LEASE: i64 = 30_000;

#[tokio::test]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn boot_wake_on_empty_queue_runs_one_cycle_then_idles() -> TestResult {
    let (pool, schema) = fresh_factory_pool("loop-boot").await?;
    sqlx::raw_sql(include_str!("support/dispatch_capacity_schema.sql")).execute(&pool).await?;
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
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn wake_during_a_cycle_runs_one_more_and_later_wakes_start_fresh() -> TestResult {
    let (pool, schema) = fresh_factory_pool("loop-wake-once").await?;
    sqlx::raw_sql(include_str!("support/dispatch_capacity_schema.sql")).execute(&pool).await?;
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
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn repeated_wakes_during_cycles_coalesce_into_one_run_each() -> TestResult {
    let (pool, schema) = fresh_factory_pool("loop-wake-many").await?;
    sqlx::raw_sql(include_str!("support/dispatch_capacity_schema.sql")).execute(&pool).await?;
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
