use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use scarlett_flow::Event;
use scarlett_flow::engine::{Status, Target};
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::{codec, projects};
use serde_json::json;
use sqlx::PgPool;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SOURCE: &str = "nodes:\n  confirm:\n    step: ask\n    config: {question: 'Confirm?'}\n    budget: {timeout: 1h}\n";

type Test = Result<(), Box<dyn std::error::Error>>;
type Running = (CancellationToken, JoinHandle<Result<(), sqlx::Error>>);

fn owner(pool: &PgPool, name: &str) -> Owner<StandardPolicy> {
    Owner::new(
        pool.clone(),
        name.to_owned(),
        format!("{name}-machine"),
        StandardPolicy::default(),
    )
}

fn spawn(pool: &PgPool, name: &str) -> Running {
    let mut owner = owner(pool, name);
    let shutdown = CancellationToken::new();
    let token = shutdown.clone();
    let task = tokio::task::spawn_local(async move { owner.run(token).await });
    (shutdown, task)
}

async fn stop(shutdown: CancellationToken, task: JoinHandle<Result<(), sqlx::Error>>) -> Test {
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(10), task).await???;
    Ok(())
}

async fn start(pool: &PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    owner::start_yaml(pool, project, key, SOURCE, json!({})).await
}

async fn shard(pool: &PgPool, run: Uuid) -> Result<i16, sqlx::Error> {
    sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id=$1")
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn timer_total(pool: &PgPool, runs: &[Uuid]) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id=ANY($1::uuid[])")
        .bind(runs)
        .fetch_one(pool)
        .await
}

async fn wait_timer_total(pool: &PgPool, runs: &[Uuid], expected: i64) -> Test {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if timer_total(pool, runs).await? == expected {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}

async fn wait_status(pool: &PgPool, project: &str, run: Uuid, status: &str) -> Test {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if projects::status(pool, project, run).await?.as_deref() == Some(status) {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}

async fn wait_failed_total(pool: &PgPool, runs: &[Uuid], expected: i64) -> Test {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let failed: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM flow.run WHERE run_id=ANY($1::uuid[]) AND status='failed'",
            )
            .bind(runs)
            .fetch_one(pool)
            .await?;
            if failed == expected {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}

async fn wait_lease_owner(pool: &PgPool, shard: i16, expected: &str) -> Test {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let actual: Option<String> =
                sqlx::query_scalar("SELECT lease_owner FROM flow.shard WHERE shard=$1")
                    .bind(shard)
                    .fetch_one(pool)
                    .await?;
            if actual.as_deref() == Some(expected) {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}

async fn timeout_counts(
    pool: &PgPool,
    runs: &[Uuid],
) -> Result<BTreeMap<Uuid, usize>, sqlx::Error> {
    let rows: Vec<(Uuid, Vec<u8>)> = sqlx::query_as(
        "SELECT run_id, body FROM flow.record WHERE run_id=ANY($1::uuid[]) ORDER BY run_id, execution, first_seq",
    )
    .bind(runs)
    .fetch_all(pool)
    .await?;
    let mut counts: BTreeMap<Uuid, usize> = runs.iter().copied().map(|run| (run, 0)).collect();
    for (run, body) in rows {
        for record in codec::decode(&body)? {
            if record.origin != "host" {
                continue;
            }
            let event: Event = serde_json::from_str(&record.body)
                .map_err(|error| sqlx::Error::Protocol(format!("invalid owner event: {error}")))?;
            if matches!(
                event,
                Event::Finished { outcome, .. } if outcome.status == Status::TimedOut
            ) && let Some(count) = counts.get_mut(&run)
            {
                *count += 1;
            }
        }
    }
    Ok(counts)
}

async fn stats_pool(pool: &PgPool) -> Result<PgPool, sqlx::Error> {
    sqlx::query("CREATE EXTENSION IF NOT EXISTS pg_stat_statements")
        .execute(pool)
        .await?;
    Ok(pool.clone())
}

fn is_due_query(query: &str) -> bool {
    let normalized = query.split_whitespace().collect::<Vec<_>>().join(" ");
    [
        "SELECT t.run_id, t.execution, t.firing, t.attempt, t.kind FROM flow.timer t JOIN flow.run r ON r.run_id = t.run_id",
        "AND t.due_at <= statement_timestamp()",
        "ORDER BY t.due_at, t.run_id, t.execution, t.firing, t.attempt, t.kind LIMIT ",
    ]
    .iter()
    .all(|part| normalized.contains(part))
}

async fn delays_stats(pool: &PgPool) -> Result<(i64, i64), sqlx::Error> {
    let row = sqlx::query_as::<_, (i64, i64)>(
        "SELECT COALESCE(sum(s.calls), 0)::bigint, COALESCE(sum(s.rows), 0)::bigint FROM pg_stat_statements s
         WHERE s.dbid = (SELECT oid FROM pg_database WHERE datname = current_database())
           AND s.query LIKE 'SELECT GREATEST(%'
           AND s.query LIKE '%FROM flow.timer t%'
           AND s.query LIKE '%EXTRACT(EPOCH FROM (t.due_at - statement_timestamp()))%'",
    )
    .fetch_one(pool)
    .await?;
    Ok(row)
}

async fn due_calls(pool: &PgPool) -> Result<i64, sqlx::Error> {
    let rows = sqlx::query_as::<_, (String, i64)>(
        "SELECT s.query, s.calls FROM pg_stat_statements s
         WHERE s.dbid = (SELECT oid FROM pg_database WHERE datname = current_database())
           AND s.query LIKE '%FROM flow.timer t%'
           AND s.query LIKE '%t.due_at <= statement_timestamp()%'",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|(query, _)| is_due_query(query))
        .map(|(_, calls)| calls)
        .sum())
}

#[test]
fn due_query_signature_excludes_maintenance_sweeps() {
    let due = "SELECT t.run_id, t.execution, t.firing, t.attempt, t.kind
         FROM flow.timer t
         JOIN flow.run r ON r.run_id = t.run_id
         WHERE r.shard = t.shard
           AND r.execution = t.execution
           AND r.shard = $1
           AND r.status = $2
           AND t.due_at <= statement_timestamp()
         ORDER BY t.due_at, t.run_id, t.execution, t.firing, t.attempt, t.kind
         LIMIT $3";
    let expiry = "WITH predecessors AS (
             SELECT s.run_id, s.execution, s.firing, s.attempt, s.claim_no, s.local_lease
             FROM flow.step s
             JOIN flow.run r USING (run_id, execution, shard)
             WHERE s.shard = $1 AND s.local_lease < $2
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer t
                   WHERE t.run_id = s.run_id AND t.execution = s.execution
                     AND t.kind IN ($3, $4) AND t.due_at <= statement_timestamp()
               )
             ORDER BY s.created_at, s.run_id, s.execution, s.firing, s.attempt
             LIMIT $5 FOR UPDATE OF s
         ) SELECT * FROM predecessors";
    let machines = "WITH targets AS MATERIALIZED (
             SELECT s.run_id, s.execution, s.firing, s.attempt, s.signal
             FROM flow.step s JOIN flow.run r USING (run_id, execution, shard)
             WHERE s.shard = ANY($1) AND s.machine = ANY($2)
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer t
                   WHERE (t.run_id, t.execution, t.firing, t.attempt) =
                         (s.run_id, s.execution, s.firing, s.attempt)
                     AND t.kind IN ($3, $4) AND t.due_at <= statement_timestamp()
               )
             ORDER BY s.run_id, s.execution, s.firing, s.attempt
             LIMIT $5 FOR UPDATE OF s
         ) SELECT * FROM targets";

    assert!(is_due_query(due));
    assert!(!is_due_query(expiry));
    assert!(!is_due_query(machines));
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL and pg_stat_statements"]
async fn near_due_hint_survives_restart_and_fires_exactly_once() -> Test {
    tokio::task::LocalSet::new()
        .run_until(near_due_hint_survives_restart_and_fires_exactly_once_inner())
        .await
}

async fn near_due_hint_survives_restart_and_fires_exactly_once_inner() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-timer-restart-{}", Uuid::new_v4());
    let run = start(pool, &project, "restart").await?;
    let running = spawn(pool, "timer-restart-a");
    wait_timer_total(pool, std::slice::from_ref(&run), 1).await?;
    stop(running.0, running.1).await?;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()+interval '300 milliseconds' WHERE run_id=$1")
        .bind(run)
        .execute(pool)
        .await?;
    let due_seconds: f64 = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM due_at)::float8 FROM flow.timer WHERE run_id=$1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    let stats = stats_pool(pool).await?;
    let before = due_calls(&stats).await?;
    let started = Instant::now();
    let running = spawn(pool, "timer-restart-b");
    wait_lease_owner(pool, shard(pool, run).await?, "timer-restart-b").await?;
    wait_status(pool, &project, run, "failed").await?;
    let elapsed = started.elapsed();
    let finished_seconds: f64 = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM finished_at)::float8 FROM flow.run WHERE run_id=$1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    let late = Duration::from_secs_f64((finished_seconds - due_seconds).max(0.0));
    let counts = timeout_counts(pool, std::slice::from_ref(&run)).await?;
    assert_eq!(counts.get(&run), Some(&1));
    assert_eq!(timer_total(pool, std::slice::from_ref(&run)).await?, 0);
    assert!(elapsed < Duration::from_secs(3), "restart took {elapsed:?}");
    assert!(late < Duration::from_secs(3), "timer fired {late:?} late");
    assert!(due_calls(&stats).await? > before);
    println!("near-due restart wall={elapsed:?}; timer lateness={late:?}");
    stop(running.0, running.1).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn lease_takeover_fires_the_database_timer_exactly_once() -> Test {
    tokio::task::LocalSet::new()
        .run_until(lease_takeover_fires_the_database_timer_exactly_once_inner())
        .await
}

async fn lease_takeover_fires_the_database_timer_exactly_once_inner() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-timer-takeover-{}", Uuid::new_v4());
    let run = start(pool, &project, "takeover").await?;
    let shard = shard(pool, run).await?;
    let first = spawn(pool, "timer-takeover-a");
    wait_timer_total(pool, std::slice::from_ref(&run), 1).await?;
    let (first_shutdown, first_task) = first;
    first_task.abort();
    let _ = first_task.await;
    drop(first_shutdown);
    super::expire(pool, shard).await?;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()+interval '300 milliseconds' WHERE run_id=$1")
        .bind(run)
        .execute(pool)
        .await?;
    let second = spawn(pool, "timer-takeover-b");
    wait_lease_owner(pool, shard, "timer-takeover-b").await?;
    tokio::time::timeout(
        Duration::from_secs(10),
        wait_status(pool, &project, run, "failed"),
    )
    .await??;
    let counts = timeout_counts(pool, std::slice::from_ref(&run)).await?;
    assert_eq!(counts.get(&run), Some(&1));
    stop(second.0, second.1).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn overdue_timer_fires_once_after_owners_restart() -> Test {
    tokio::task::LocalSet::new().run_until(async {
        let db = super::fixture().await?;
        let pool = &db.pool;
        owner::install(pool).await?;
        let project = format!("overdue-restart-{}", Uuid::new_v4());
        let run = start(pool, &project, "overdue").await?;
        let first = spawn(pool, "overdue-first");
        wait_timer_total(pool, &[run], 1).await?;
        stop(first.0, first.1).await?;
        sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1")
            .bind(run).execute(pool).await?;
        let second = spawn(pool, "overdue-second");
        wait_status(pool, &project, run, "failed").await?;
        assert_eq!(timeout_counts(pool, &[run]).await?.get(&run), Some(&1));
        assert_eq!(timer_total(pool, &[run]).await?, 0);
        stop(second.0, second.1).await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    }).await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn competing_owners_fire_one_due_timer() -> Test {
    tokio::task::LocalSet::new().run_until(async {
        let db = super::fixture().await?;
        let pool = &db.pool;
        owner::install(pool).await?;
        let project = format!("timer-race-{}", Uuid::new_v4());
        let run = start(pool, &project, "race").await?;
        let seed = spawn(pool, "race-seed");
        wait_timer_total(pool, &[run], 1).await?;
        stop(seed.0, seed.1).await?;
        sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1")
            .bind(run).execute(pool).await?;
        let first = spawn(pool, "race-first");
        let second = spawn(pool, "race-second");
        wait_status(pool, &project, run, "failed").await?;
        stop(first.0, first.1).await?;
        stop(second.0, second.1).await?;
        assert_eq!(timeout_counts(pool, &[run]).await?.get(&run), Some(&1));
        assert_eq!(timer_total(pool, &[run]).await?, 0);
        Ok::<(), Box<dyn std::error::Error>>(())
    }).await
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancellation_makes_pending_timer_hints_harmless() -> Test {
    tokio::task::LocalSet::new()
        .run_until(cancellation_makes_pending_timer_hints_harmless_inner())
        .await
}

async fn cancellation_makes_pending_timer_hints_harmless_inner() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-timer-cancel-{}", Uuid::new_v4());
    let run = start(pool, &project, "cancel").await?;
    let first = spawn(pool, "timer-cancel-a");
    wait_timer_total(pool, std::slice::from_ref(&run), 1).await?;
    stop(first.0, first.1).await?;
    sqlx::query(
        "UPDATE flow.timer SET due_at=clock_timestamp()+interval '2 seconds' WHERE run_id=$1",
    )
    .bind(run)
    .execute(pool)
    .await?;
    let running = spawn(pool, "timer-cancel");
    wait_lease_owner(pool, shard(pool, run).await?, "timer-cancel").await?;
    assert!(
        owner::control(
            pool,
            &project,
            run,
            "cancel-timer",
            &Event::Cancel(Target::Root)
        )
        .await?
    );
    wait_status(pool, &project, run, "cancelled").await?;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("cancelled")
    );
    assert_eq!(
        timeout_counts(pool, std::slice::from_ref(&run))
            .await?
            .get(&run),
        Some(&0)
    );
    assert_eq!(timer_total(pool, std::slice::from_ref(&run)).await?, 0);
    stop(running.0, running.1).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL and pg_stat_statements"]
async fn full_due_page_drains_513_runs_without_fallback_delay() -> Test {
    tokio::task::LocalSet::new()
        .run_until(full_due_page_drains_513_runs_without_fallback_delay_inner())
        .await
}

async fn full_due_page_drains_513_runs_without_fallback_delay_inner() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-timer-page-{}", Uuid::new_v4());
    let keys: Vec<String> = (0..513).map(|index| format!("page-{index}")).collect();
    let mut runs = Vec::with_capacity(keys.len());
    for chunk in keys.chunks(32) {
        let started = futures::future::try_join_all(
            chunk
                .iter()
                .map(|key| owner::start_yaml(pool, &project, key, SOURCE, json!({}))),
        )
        .await?;
        runs.extend(started);
    }
    let first = spawn(pool, "timer-page-a");
    wait_timer_total(pool, &runs, 513).await?;
    stop(first.0, first.1).await?;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 millisecond' WHERE run_id=ANY($1::uuid[])")
        .bind(&runs)
        .execute(pool)
        .await?;
    let stats = stats_pool(pool).await?;
    let before = due_calls(&stats).await?;
    let started = Instant::now();
    let second = spawn(pool, "timer-page-b");
    wait_failed_total(pool, &runs, 513).await?;
    let elapsed = started.elapsed();
    let counts = timeout_counts(pool, &runs).await?;
    assert_eq!(counts.len(), 513);
    assert!(counts.values().all(|count| *count == 1));
    assert!(
        elapsed < Duration::from_secs(5),
        "513 timers took {elapsed:?}"
    );
    assert!(due_calls(&stats).await? - before >= 2);
    println!("513 due timers drained in {elapsed:?}");
    stop(second.0, second.1).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn backward_database_clock_cannot_fire_early_or_lose_the_timer() -> Test {
    tokio::task::LocalSet::new()
        .run_until(backward_database_clock_cannot_fire_early_or_lose_the_timer_inner())
        .await
}

async fn backward_database_clock_cannot_fire_early_or_lose_the_timer_inner() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-timer-clock-{}", Uuid::new_v4());
    let run = start(pool, &project, "clock").await?;
    let first = spawn(pool, "timer-clock-a");
    wait_timer_total(pool, std::slice::from_ref(&run), 1).await?;
    stop(first.0, first.1).await?;
    sqlx::query(
        "UPDATE flow.timer SET due_at=clock_timestamp()+interval '2 seconds' WHERE run_id=$1",
    )
    .bind(run)
    .execute(pool)
    .await?;
    let second = spawn(pool, "timer-clock-b");
    wait_lease_owner(pool, shard(pool, run).await?, "timer-clock-b").await?;
    tokio::time::sleep(Duration::from_millis(100)).await;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()+interval '1 hour' WHERE run_id=$1")
        .bind(run)
        .execute(pool)
        .await?;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("running")
    );
    assert_eq!(
        timeout_counts(pool, std::slice::from_ref(&run))
            .await?
            .get(&run),
        Some(&0)
    );
    sqlx::query(
        "UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 millisecond' WHERE run_id=$1",
    )
    .bind(run)
    .execute(pool)
    .await?;
    let started = Instant::now();
    wait_status(pool, &project, run, "failed").await?;
    assert!(started.elapsed() < Duration::from_secs(8));
    assert_eq!(
        timeout_counts(pool, std::slice::from_ref(&run))
            .await?
            .get(&run),
        Some(&1)
    );
    stop(second.0, second.1).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL and pg_stat_statements"]
async fn disconnected_queue_waits_for_bounded_fallback() -> Test {
    tokio::task::LocalSet::new()
        .run_until(disconnected_queue_waits_for_bounded_fallback_inner())
        .await
}

async fn disconnected_queue_waits_for_bounded_fallback_inner() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-timer-disconnected-{}", Uuid::new_v4());
    let run = start(pool, &project, "disconnected").await?;
    let running = spawn(pool, "timer-disconnected");
    wait_timer_total(pool, std::slice::from_ref(&run), 1).await?;
    wait_lease_owner(pool, shard(pool, run).await?, "timer-disconnected").await?;
    let stats = stats_pool(pool).await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if delays_stats(&stats).await?.1 >= 1 {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    let before = due_calls(&stats).await?;
    let (hint_calls, hint_rows) = delays_stats(&stats).await?;
    let deleted: (i32, i64, i32, String, i16) = sqlx::query_as(
        "DELETE FROM flow.timer WHERE run_id=$1 RETURNING execution,firing,attempt,kind,shard",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut previous = (hint_calls, hint_rows);
        loop {
            let current = delays_stats(&stats).await?;
            if current.0 > previous.0 && current.1 == previous.1 {
                return Ok::<(), sqlx::Error>(());
            }
            previous = current;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    let started = Instant::now();
    sqlx::query("ALTER TABLE flow.timer DISABLE TRIGGER timer_wakeup")
        .execute(pool)
        .await?;
    let inserted = sqlx::query("INSERT INTO flow.timer (run_id,execution,firing,attempt,kind,shard,due_at) VALUES ($1,$2,$3,$4,$5,$6,clock_timestamp()+interval '300 milliseconds')")
        .bind(run)
        .bind(deleted.0)
        .bind(deleted.1)
        .bind(deleted.2)
        .bind(deleted.3)
        .bind(deleted.4)
        .execute(pool)
        .await;
    sqlx::query("ALTER TABLE flow.timer ENABLE TRIGGER timer_wakeup")
        .execute(pool)
        .await?;
    assert_eq!(inserted?.rows_affected(), 1);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("running")
    );
    let idle_calls = due_calls(&stats).await? - before;
    assert!(
        idle_calls <= 1,
        "disconnected queue issued {idle_calls} early polls"
    );
    wait_status(pool, &project, run, "failed").await?;
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(3),
        "fallback polled too early after {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(8),
        "fallback took {elapsed:?}"
    );
    assert_eq!(
        timeout_counts(pool, std::slice::from_ref(&run))
            .await?
            .get(&run),
        Some(&1)
    );
    println!("disconnected queue fallback lateness={elapsed:?}");
    stop(running.0, running.1).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL and pg_stat_statements"]
async fn idle_owner_bounds_due_query_rate() -> Test {
    tokio::task::LocalSet::new()
        .run_until(idle_owner_bounds_due_query_rate_inner())
        .await
}

async fn idle_owner_bounds_due_query_rate_inner() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-timer-idle-{}", Uuid::new_v4());
    let run = start(pool, &project, "idle").await?;
    let running = spawn(pool, "timer-idle");
    wait_timer_total(pool, std::slice::from_ref(&run), 1).await?;
    wait_lease_owner(pool, shard(pool, run).await?, "timer-idle").await?;
    let stats = stats_pool(pool).await?;
    let before = due_calls(&stats).await?;
    let started = Instant::now();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let calls = due_calls(&stats).await? - before;
    let seconds = started.elapsed().as_secs_f64();
    println!(
        "idle due queries/sec={:.3} ({calls} calls in {seconds:.3}s)",
        calls as f64 / seconds
    );
    assert!(
        calls <= 1,
        "idle fallback issued {calls} due queries in {seconds:.3}s"
    );
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("running")
    );
    stop(running.0, running.1).await?;
    Ok(())
}
