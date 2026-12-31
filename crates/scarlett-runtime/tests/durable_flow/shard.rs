use scarlett_runtime::flow::store::{runs, shard, types::ShardLease};
use sqlx::PgPool;
use tokio::sync::Barrier;

async fn claim(
    pool: &PgPool,
    project: &str,
    owner: &str,
    version: i32,
) -> Result<ShardLease, sqlx::Error> {
    let id = shard::provision(pool, version).await?[shard::for_project(project) as usize];
    shard::claim(pool, id, owner, &[version], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard claim missing".into()))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn initializes_and_assigns_all_64_shards() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let shards = shard::provision(&db.pool, 1).await?;
    let rows: Vec<(i16, i16, i32)> =
        sqlx::query_as("SELECT shard, slot, engine_version FROM flow.shard ORDER BY slot")
            .fetch_all(&db.pool)
            .await?;
    assert_eq!(rows.len(), 64);
    assert_eq!(shards.len(), 64);
    for (slot, row) in rows.into_iter().enumerate() {
        assert_eq!(row, (shards[slot], slot as i16, 1));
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
    let id = shard::provision(&db.pool, 1).await?[shard::for_project("competing") as usize];
    let left_pool = db.pool.clone();
    let right_pool = db.pool.clone();
    let left_barrier = barrier.clone();
    let right_barrier = barrier.clone();
    let left = tokio::spawn(async move {
        left_barrier.wait().await;
        shard::claim(&left_pool, id, "owner-left", &[1], 30_000).await
    });
    let right = tokio::spawn(async move {
        right_barrier.wait().await;
        shard::claim(&right_pool, id, "owner-right", &[1], 30_000).await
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
async fn owner_must_support_the_pinned_engine_version() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    crate::seed_run(&db.pool, "unsupported-owner", "run", "{}", 7, "{}", None).await?;
    let slot = shard::for_project("unsupported-owner") as usize;
    let shard_id = shard::provision(&db.pool, 7).await?[slot];
    let refused = shard::claim(&db.pool, shard_id, "owner-v1", &[1], 30_000).await?;
    assert!(refused.is_none());
    let accepted = shard::claim(&db.pool, shard_id, "owner-v7", &[7], 30_000).await?;
    assert!(accepted.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_is_isolated_for_colliding_projects_on_different_versions()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let first = "version-matrix-0";
    let slot = shard::for_project(first);
    let second = (1..10_000)
        .map(|index| format!("version-matrix-{index}"))
        .find(|candidate| shard::for_project(candidate) == slot)
        .expect("collision");
    let one = crate::seed_run(pool, first, "first", "{}", 11, "{}", None).await?;
    let two = crate::seed_run(pool, &second, "second", "{}", 12, "{}", None).await?;
    let left = claim(pool, first, "left", 11).await?;
    let right = claim(pool, &second, "right", 12).await?;
    assert_ne!(left.shard, right.shard);
    super::expire(pool, right.shard).await?;
    assert!(
        shard::claim(pool, right.shard, "left", &[11], 30_000)
            .await?
            .is_none()
    );
    let replacement = shard::claim(pool, right.shard, "both", &[11, 12], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("takeover missing".into()))?;
    assert!(shard::renew(pool, &left, 30_000).await?);
    assert!(runs::view(pool, &left, one).await?.is_some());
    assert!(runs::view(pool, &left, two).await?.is_none());
    assert!(runs::view(pool, &replacement, two).await?.is_some());
    assert!(runs::view(pool, &replacement, one).await?.is_none());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn live_owner_does_not_block_other_version_admission() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let project = "start-version";
    let lease = claim(&db.pool, project, "owner-v1", 1).await?;
    let run = crate::seed_run(&db.pool, project, "new-version", "{}", 2, "{}", None).await?;
    assert!(runs::view(&db.pool, &lease, run).await?.is_none());
    let second = claim(&db.pool, project, "owner-v2", 2).await?;
    assert!(runs::view(&db.pool, &second, run).await?.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn expired_owner_cannot_renew_or_view_after_takeover() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let old = claim(&db.pool, "owner-crash", "owner-old", 1).await?;
    super::expire(&db.pool, old.shard).await?;
    let new = claim(&db.pool, "owner-crash", "owner-new", 1).await?;
    assert_ne!(old.lease_no, new.lease_no);
    assert!(!shard::renew(&db.pool, &old, 30_000).await?);
    let run_id = crate::seed_run(&db.pool, "owner-crash", "run", "{}", 1, "{}", None).await?;
    assert!(runs::view(&db.pool, &old, run_id).await?.is_none());
    assert!(runs::view(&db.pool, &new, run_id).await?.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_unsupported_takeover_cannot_block_pinned_admission() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let project = "concurrent-expired-unsupported";
    let old = claim(&db.pool, project, "owner-old", 2).await?;
    let shard_id = old.shard;
    super::expire(&db.pool, shard_id).await?;
    let barrier = std::sync::Arc::new(Barrier::new(3));
    let claim_pool = db.pool.clone();
    let claim_barrier = barrier.clone();
    let admission_pool = db.pool.clone();
    let admission_barrier = barrier.clone();
    let claim_future = tokio::spawn(async move {
        claim_barrier.wait().await;
        shard::claim(&claim_pool, shard_id, "owner-v1", &[1], 30_000).await
    });
    let admission_future = tokio::spawn(async move {
        admission_barrier.wait().await;
        crate::seed_run(&admission_pool, project, "unsupported", "{}", 2, "{}", None).await
    });
    barrier.wait().await;
    let claimed = claim_future
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??;
    let admitted = admission_future
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??;
    assert!(claimed.is_none());
    let owner = claim(&db.pool, project, "owner-v2", 2).await?;
    assert_eq!(owner.lease_no, old.lease_no + 1);
    assert!(runs::view(&db.pool, &old, admitted).await?.is_none());
    assert!(runs::view(&db.pool, &owner, admitted).await?.is_some());
    let run_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2",
    )
    .bind(project)
    .bind("unsupported")
    .fetch_one(&db.pool)
    .await?;
    let inbox_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id IN (SELECT run_id FROM flow.run WHERE project_id = $1 AND start_key = $2)",
    )
    .bind(project)
    .bind("unsupported")
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(run_count, 1);
    assert_eq!(inbox_count, 1);
    Ok(())
}
