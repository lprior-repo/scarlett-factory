use scarlett_runtime::flow::store::{runs, shard, types::ShardLease};
use sqlx::PgPool;
use tokio::sync::Barrier;

async fn claim(
    pool: &PgPool,
    project: &str,
    owner: &str,
    versions: &[i32],
    ttl: i64,
) -> Result<ShardLease, sqlx::Error> {
    shard::claim(pool, shard::for_project(project), owner, versions, ttl)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard claim missing".into()))
}

async fn expire(pool: &PgPool, shard_id: i16) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE flow.shard SET lease_until = clock_timestamp() - interval '1 second' WHERE shard = $1")
        .bind(shard_id)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn initializes_and_assigns_all_64_shards() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.shard")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(rows, 64);
    for shard_id in 0..64_i16 {
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.shard WHERE shard = $1")
            .bind(shard_id)
            .fetch_one(&db.pool)
            .await?;
        assert_eq!(count, 1);
    }
    for project in ["shard-a", "shard-b", "shard-c", "shard-d", "shard-e"] {
        assert!((0..64).contains(&shard::for_project(project)));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn competing_owners_only_one_can_claim_a_shard() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let barrier = std::sync::Arc::new(Barrier::new(3));
    let left_pool = db.pool.clone();
    let right_pool = db.pool.clone();
    let left_barrier = barrier.clone();
    let right_barrier = barrier.clone();
    let left = tokio::spawn(async move {
        left_barrier.wait().await;
        shard::claim(
            &left_pool,
            shard::for_project("competing"),
            "owner-left",
            &[1],
            30_000,
        )
        .await
    });
    let right = tokio::spawn(async move {
        right_barrier.wait().await;
        shard::claim(
            &right_pool,
            shard::for_project("competing"),
            "owner-right",
            &[1],
            30_000,
        )
        .await
    });
    barrier.wait().await;
    let left = left
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??;
    let right = right
        .await
        .map_err(|e| sqlx::Error::Protocol(e.to_string().into()))??;
    assert_eq!(left.is_some() as u8 + right.is_some() as u8, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn owner_must_support_every_running_engine_version() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    runs::start(&db.pool, "unsupported-owner", "run", "{}", 7, "{}", None).await?;
    let shard_id = shard::for_project("unsupported-owner");
    let refused = shard::claim(&db.pool, shard_id, "owner-v1", &[1], 30_000).await?;
    assert!(refused.is_none());
    let accepted = shard::claim(&db.pool, shard_id, "owner-v7", &[7], 30_000).await?;
    assert!(accepted.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_requires_all_live_versions_and_ignores_terminal_versions()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let first = "version-matrix-0";
    let shard_id = shard::for_project(first);
    let second = (1..10_000)
        .map(|index| format!("version-matrix-{index}"))
        .find(|candidate| shard::for_project(candidate) == shard_id)
        .expect("collision");
    runs::start(&db.pool, first, "first", "{}", 11, "{}", None).await?;
    runs::start(&db.pool, &second, "second", "{}", 12, "{}", None).await?;
    assert!(
        shard::claim(&db.pool, shard_id, "partial-owner", &[11], 30_000)
            .await?
            .is_none()
    );
    assert!(
        shard::claim(&db.pool, shard_id, "full-owner", &[11, 12], 30_000)
            .await?
            .is_some()
    );
    expire(&db.pool, shard_id).await?;
    sqlx::query("UPDATE flow.run SET status = 'success', finished_at = clock_timestamp() WHERE shard = $1 AND engine_version = 12")
        .bind(shard_id)
        .execute(&db.pool)
        .await?;
    assert!(
        shard::claim(&db.pool, shard_id, "terminal-owner", &[11], 30_000)
            .await?
            .is_some()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn live_owner_refuses_incompatible_new_start() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let lease = claim(&db.pool, "start-version", "owner-v1", &[1], 30_000).await?;
    assert_eq!(lease.shard, shard::for_project("start-version"));
    let result = runs::start(
        &db.pool,
        "start-version",
        "new-version",
        "{}",
        2,
        "{}",
        None,
    )
    .await;
    assert!(result.is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn expired_owner_cannot_renew_or_view_after_takeover() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let old = claim(&db.pool, "owner-crash", "owner-old", &[1], 30_000).await?;
    expire(&db.pool, old.shard).await?;
    let new = claim(&db.pool, "owner-crash", "owner-new", &[1], 30_000).await?;
    assert_ne!(old.lease_no, new.lease_no);
    assert!(!shard::renew(&db.pool, &old, 30_000).await?);
    let run_id = runs::start(&db.pool, "owner-crash", "run", "{}", 1, "{}", None).await?;
    assert!(runs::view(&db.pool, &old, run_id).await?.is_none());
    assert!(runs::view(&db.pool, &new, run_id).await?.is_some());
    Ok(())
}
