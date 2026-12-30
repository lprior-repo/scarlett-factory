use std::time::Duration;

use scarlett_runtime::flow::{
    owner::{self, ENGINE_VERSION, Owner, StandardPolicy},
    store::{projects, runs, shard},
};
use serde_json::json;
use sqlx::PgPool;

const PROJECT: &str = "owner-retire";
const SOURCE: &str = "nodes: {once: {step: noop}}";

type Test = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn retirement_preserves_history_dedupe_and_leases_until_explicit_reopen() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let shards = owner::install(pool).await?;
    let slot = shard::for_project(PROJECT) as usize;
    let standby = shard::claim(
        pool,
        shards[(slot + 1) % shards.len()],
        "standby",
        &[ENGINE_VERSION],
        30_000,
    )
    .await?
    .ok_or("standby shard unavailable")?;
    let start = |key| owner::start_yaml(pool, PROJECT, key, SOURCE, json!({}));
    let run = start("original").await?;
    assert!(!shard::set_accepting(pool, ENGINE_VERSION, false).await?);
    let mut driver = Owner::new(
        pool.clone(),
        "retirement-owner".into(),
        "retirement-machine".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shards[slot]).await?);
    for _ in 0..8 {
        driver.tick().await?;
        if projects::status(pool, PROJECT, run).await?.as_deref() == Some("success") {
            break;
        }
    }
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "success");
    assert!(
        before["timeline"]
            .as_array()
            .is_some_and(|events| !events.is_empty())
    );
    assert!(shard::set_accepting(pool, ENGINE_VERSION, false).await?);
    assert!(shard::set_accepting(pool, ENGINE_VERSION, false).await?);
    assert_eq!(owner::install(pool).await?, shards);
    assert_eq!(shard::provision(pool, ENGINE_VERSION).await?, shards);
    assert!(shard::renew(pool, &standby, 30_000).await?);
    let after = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(after["status"], "success");
    assert_eq!(after["timeline"], before["timeline"]);
    assert_eq!(start("original").await?, run);
    assert!(matches!(
        owner::start_yaml(pool, PROJECT, "original", SOURCE, json!({"changed": true})).await,
        Err(sqlx::Error::Protocol(reason)) if reason == "start conflict"
    ));
    assert!(matches!(
        start("next").await,
        Err(sqlx::Error::Protocol(reason)) if reason == "retired engine version"
    ));
    assert!(shard::set_accepting(pool, ENGINE_VERSION, true).await?);
    assert_ne!(start("next").await?, run);
    assert!(shard::set_accepting(pool, ENGINE_VERSION, true).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn retirement_is_local_to_a_complete_dedicated_version() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    for version in [-1, 0, 7] {
        assert!(!shard::set_accepting(pool, version, false).await?);
        assert!(!shard::set_accepting(pool, version, true).await?);
    }
    let shards = shard::provision(pool, 7).await?;
    let graph = super::pack("{}");
    crate::seed_run(pool, PROJECT, "current", "{}", 1, "{}", None).await?;
    runs::start_compiled(pool, PROJECT, "other", "{}", &graph, 8, "{}", None).await?;
    assert!(shard::set_accepting(pool, 7, false).await?);
    assert!(matches!(
        crate::seed_run(pool, PROJECT, "closed", "{}", 7, "{}", None).await,
        Err(sqlx::Error::Protocol(reason)) if reason == "retired engine version"
    ));
    crate::seed_run(pool, PROJECT, "current-next", "{}", 1, "{}", None).await?;
    runs::start_compiled(pool, PROJECT, "other-next", "{}", &graph, 8, "{}", None).await?;
    assert!(!shard::set_accepting(pool, 8, false).await?);
    sqlx::query("DELETE FROM flow.shard WHERE shard = $1")
        .bind(shards[0])
        .execute(pool)
        .await?;
    assert!(!shard::set_accepting(pool, 7, true).await?);
    assert!(!shard::set_accepting(pool, 7, false).await?);
    let closed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.shard WHERE engine_version = 7 AND NOT accepting",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(closed, 63);
    Ok(())
}

async fn wait_for_lock_queue(pool: &PgPool, size: i64) -> Result<(), sqlx::Error> {
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND backend_type = 'client backend'
               AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if waiting >= size {
            return Ok(());
        }
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_start_and_retirement_follow_shard_lock_order() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let graph = super::pack("{}");
    for (version, key, start_first) in [(7, "start-first", true), (8, "retire-first", false)] {
        let shards = shard::provision(pool, version).await?;
        let mut gate = pool.begin().await?;
        sqlx::query("SELECT shard FROM flow.shard WHERE shard = $1 FOR UPDATE")
            .bind(shards[shard::for_project(PROJECT) as usize])
            .fetch_one(&mut *gate)
            .await?;
        let start = async {
            if !start_first {
                wait_for_lock_queue(pool, 1).await?;
            }
            runs::start_compiled(pool, PROJECT, key, "{}", &graph, version, "{}", None).await
        };
        let retire = async {
            if start_first {
                wait_for_lock_queue(pool, 1).await?;
            }
            shard::set_accepting(pool, version, false).await
        };
        let release = async {
            wait_for_lock_queue(pool, 2).await?;
            gate.commit().await
        };
        let (started, retired, released) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(start, retire, release)
        })
        .await?;
        released?;
        assert_eq!(retired?, !start_first);
        if start_first {
            assert_eq!(
                projects::status(pool, PROJECT, started?).await?.as_deref(),
                Some("running")
            );
        } else {
            assert!(matches!(
                started,
                Err(sqlx::Error::Protocol(reason)) if reason == "retired engine version"
            ));
        }
    }
    Ok(())
}
