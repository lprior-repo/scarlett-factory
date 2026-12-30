#![cfg(feature = "flow-engine")]

use scarlett_flow::{Event, engine::Target};
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::projects;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "owner-crowded";
type Test = Result<(), Box<dyn std::error::Error>>;
type Driver = Owner<StandardPolicy>;

async fn driver(pool: &PgPool, run: Uuid) -> Result<Driver, sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        Uuid::new_v4().to_string(),
        "crowded-machine".into(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok(owner)
}

async fn assert_quiescent(pool: &PgPool, run: Uuid) -> Result<(), sqlx::Error> {
    let unapplied: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(unapplied, 0);
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id = $1 AND state IN ('queued', 'running')",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(live, 0);
    Ok(())
}

async fn crowded_case(pool: &PgPool, count: usize, event: Event, suffix: &str) -> Test {
    let project = format!("{PROJECT}-{suffix}-{}", Uuid::new_v4());
    let run = owner::start_yaml(
        pool,
        &project,
        "crowded",
        "nodes: {wait: {step: ask, config: {question: Ready}}}\n",
        json!({}),
    )
    .await?;
    let mut owner = driver(pool, run).await?;
    owner.tick().await?;
    let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(waiting, 1);
    for index in 0..count {
        assert!(owner::control(pool, &project, run, &format!("crowded-{index}"), &event,).await?);
    }
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(queued, count as i64);
    let mut progress = None;
    for tick in 1..=32 {
        owner.tick().await?;
        let status = projects::status(pool, &project, run).await?;
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL",
        )
        .bind(run)
        .fetch_one(pool)
        .await?;
        if status.as_deref() == Some("cancelled") && pending == 0 {
            progress = Some(tick);
            break;
        }
    }
    let ticks = progress.ok_or("crowded control did not reach a terminal status and drain")?;
    assert!(ticks <= 32);
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("cancelled")
    );
    assert_quiescent(pool, run).await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    super::expire(pool, shard).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn owner_processes_101_distinct_controls_on_one_waiting_ask() -> Test {
    let db = super::fixture().await?;
    owner::install(&db.pool).await?;
    crowded_case(&db.pool, 101, Event::Cancel(Target::Root), "cancel-101").await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn owner_processes_over_512_controls_with_root_cancel_and_kill() -> Test {
    let db = super::fixture().await?;
    owner::install(&db.pool).await?;
    crowded_case(&db.pool, 513, Event::Cancel(Target::Root), "cancel-513").await?;
    crowded_case(&db.pool, 513, Event::Kill(Target::Root), "kill-513").await
}
