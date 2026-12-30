#![cfg(feature = "flow-engine")]

use std::time::Duration;

use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::types::StepKey;
use serde_json::json;
use sqlx::PgPool;
use tokio::task::yield_now;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type Test = Result<(), Box<dyn std::error::Error>>;

const SOURCE: &str = "nodes: {ask: {step: ask, config: {question: Ready}}}\n";

async fn shard(pool: &PgPool, run: Uuid) -> Result<i16, sqlx::Error> {
    sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn observe_ask(pool: &PgPool, run: Uuid) -> Result<StepKey, sqlx::Error> {
    loop {
        if let Some((execution, firing, attempt)) = sqlx::query_as::<_, (i32, i64, i32)>(
            "SELECT s.execution, s.firing, s.attempt
             FROM flow.step s
             JOIN flow.run r USING (run_id)
             WHERE s.run_id = $1 AND r.status = 'running'
               AND s.queue = 'wait' AND s.state = 'queued'
             ORDER BY s.firing LIMIT 1",
        )
        .bind(run)
        .fetch_optional(pool)
        .await?
        {
            return Ok(StepKey {
                run_id: run,
                execution,
                firing,
                attempt,
            });
        }
        yield_now().await;
    }
}

async fn assert_released(pool: &PgPool, shard: i16) -> Result<(), sqlx::Error> {
    let released: bool = sqlx::query_scalar(
        "SELECT COALESCE(lease_until <= clock_timestamp(), true)
         FROM flow.shard WHERE shard = $1",
    )
    .bind(shard)
    .fetch_one(pool)
    .await?;
    assert!(released);
    Ok(())
}

async fn owner(pool: &PgPool, name: &str) -> Owner<StandardPolicy> {
    Owner::new(
        pool.to_owned(),
        name.into(),
        format!("{name}-machine"),
        StandardPolicy::default(),
    )
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn owner_run_wakes_for_an_ask_started_after_the_loop_begins() -> Test {
    let db = super::fixture().await?;
    owner::install(&db.pool).await?;
    let project = format!("owner-notify-after-{}", Uuid::new_v4());
    let ready = owner::start_yaml(&db.pool, &project, "watch", SOURCE, json!({})).await?;
    let mut owner = owner(&db.pool, "owner-notify-after").await;
    let shutdown = CancellationToken::new();
    let mut running = Box::pin(owner.run(shutdown.clone()));
    tokio::select! {
        result = &mut running => return Err(format!("owner stopped during startup: {result:?}").into()),
        result = tokio::time::timeout(Duration::from_secs(5), observe_ask(&db.pool, ready)) => { result??; },
    }
    let run = owner::start_yaml(&db.pool, &project, "ask", SOURCE, json!({})).await?;
    let shard = shard(&db.pool, run).await?;
    let key = tokio::select! {
        result = &mut running => return Err(format!("owner stopped before observing ask: {result:?}").into()),
        result = tokio::time::timeout(Duration::from_secs(5), observe_ask(&db.pool, run)) => result??,
    };
    assert_eq!(key.run_id, run);
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), &mut running).await??;
    assert_released(&db.pool, shard).await?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn owner_run_processes_a_preexisting_start_inbox_and_releases_cleanly() -> Test {
    let db = super::fixture().await?;
    owner::install(&db.pool).await?;
    let project = format!("owner-notify-before-{}", Uuid::new_v4());
    let run = owner::start_yaml(&db.pool, &project, "ask", SOURCE, json!({})).await?;
    let shard = shard(&db.pool, run).await?;
    let mut owner = owner(&db.pool, "owner-notify-before").await;
    let shutdown = CancellationToken::new();
    let mut running = Box::pin(owner.run(shutdown.clone()));

    let key = tokio::select! {
        result = &mut running => return Err(format!("owner stopped before processing inbox: {result:?}").into()),
        result = tokio::time::timeout(Duration::from_secs(5), observe_ask(&db.pool, run)) => result??,
    };
    assert_eq!(key.run_id, run);
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), &mut running).await??;
    assert_released(&db.pool, shard).await?;
    Ok(())
}
