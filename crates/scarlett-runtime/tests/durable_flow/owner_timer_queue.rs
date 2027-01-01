use std::str::FromStr;
use std::time::{Duration, Instant};

use scarlet_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlet_runtime::flow::store::projects;
use serde_json::json;
use sqlx::{PgPool, PgPoolOptions, postgres::PgConnectOptions};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SOURCE: &str = "nodes:\n  confirm:\n    step: ask\n    config: {question: 'Confirm?'}\n    budget: {timeout: 1500ms}\n";

type Test = Result<(), Box<dyn std::error::Error>>;

fn owner(pool: &PgPool, name: &str) -> Owner<StandardPolicy> {
    Owner::new(
        pool.clone(),
        name.to_owned(),
        format!("{name}-machine"),
        StandardPolicy::default(),
    )
}

async fn stats_pool(pool: &PgPool) -> Result<PgPool, sqlx::Error> {
    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(pool)
        .await?;
    let url = std::env::var("SCARLETT_PG_TEST_URL")
        .map_err(|_| sqlx::Error::Configuration("SCARLETT_PG_TEST_URL is required for query metrics".into()))?;
    let options = PgConnectOptions::from_str(&url)?.database(&database);
    let stats = PgPoolOptions::new().max_connections(1).connect_with(options).await?;
    sqlx::query("CREATE EXTENSION IF NOT EXISTS pg_stat_statements")
        .execute(&stats)
        .await?;
    Ok(stats)
}

async fn due_calls(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COALESCE(sum(s.calls), 0)::bigint FROM pg_stat_statements s
         WHERE s.dbid = (SELECT oid FROM pg_database WHERE datname = current_database())
           AND s.userid = (SELECT oid FROM pg_roles WHERE rolname = current_user)
           AND s.query LIKE '%FROM flow.timer t%'
           AND s.query LIKE '%t.due_at <= statement_timestamp()%'",
    )
    .fetch_one(pool)
    .await
}

async fn wait_status(pool: &PgPool, project: &str, run: Uuid, status: &str) -> Test {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if projects::status(pool, project, run).await?.as_deref() == Some(status) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn owner_timer_wakes_near_due_and_idle_due_queries_are_bounded() -> Test {
    let db = super::fixture().await?;
    owner::install(&db.pool).await?;
    let project = format!("owner-timer-queue-{}", Uuid::new_v4());
    let run = owner::start_yaml(&db.pool, &project, "timer", SOURCE, json!({})).await?;
    let mut running_owner = owner(&db.pool, "timer-queue-owner");
    let shutdown = CancellationToken::new();
    let mut running = Box::pin(running_owner.run(shutdown.clone()));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id=$1")
                .bind(run)
                .fetch_one(&db.pool)
                .await?;
            if pending == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await??;
    let due_at: std::time::SystemTime = sqlx::query_scalar(
        "SELECT due_at FROM flow.timer WHERE run_id=$1 AND kind='timeout'",
    )
    .bind(run)
    .fetch_one(&db.pool)
    .await?;
    let stats = stats_pool(&db.pool).await?;
    let before = due_calls(&stats).await?;
    let idle_started = Instant::now();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let active_calls = due_calls(&stats).await? - before;
    wait_status(&db.pool, &project, run, "failed").await?;
    let fired_at = sqlx::query_scalar::<_, std::time::SystemTime>(
        "SELECT finished_at FROM flow.run WHERE run_id=$1",
    )
    .bind(run)
    .fetch_one(&db.pool)
    .await?;
    let late = fired_at.duration_since(due_at)?;
    println!("timer lateness={late:?}; due queries while timer pending for 200ms={active_calls}");
    assert!(late < Duration::from_millis(500), "timer fired {late:?} late");
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), &mut running).await??;

    let run = owner::start_yaml(&db.pool, &project, "idle", SOURCE, json!({})).await?;
    let mut idle_owner = owner(&db.pool, "timer-queue-idle");
    let idle_shutdown = CancellationToken::new();
    let mut idle_running = Box::pin(idle_owner.run(idle_shutdown.clone()));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id=$1")
                .bind(run)
                .fetch_one(&db.pool)
                .await?;
            if pending == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok::<_, sqlx::Error>(())
    })
    .await??;
    sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()+interval '1 hour' WHERE run_id=$1")
        .bind(run)
        .execute(&db.pool)
        .await?;
    let stats = stats_pool(&db.pool).await?;
    let before = due_calls(&stats).await?;
    let started = Instant::now();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let calls = due_calls(&stats).await? - before;
    let seconds = started.elapsed().as_secs_f64();
    println!("idle due queries/sec={:.3} ({calls} calls in {seconds:.3}s); active sample started {idle_started:?}", idle_started.elapsed());
    assert!(calls <= 2, "idle fallback issued {calls} due queries in {seconds:.3}s");
    idle_shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), &mut idle_running).await??;
    Ok(())
}

