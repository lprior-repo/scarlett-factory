use scarlett_runtime::flow::store::{runs, schema, shard, turn, types::Save};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

async fn start(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, "owner-handoff", key, "{}", 1, "{}", None).await
}

async fn hold_shard_share(
    pool: &PgPool,
    shard_id: i16,
) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT shard FROM flow.shard WHERE shard = $1 FOR SHARE")
        .bind(shard_id)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn active_writer_share_lock_blocks_takeover_until_release() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run = start(pool, "share-lock").await?;
    let old = super::lease(pool, run, "owner-a").await?;
    super::expire(pool, old.shard).await?;
    let holder = hold_shard_share(pool, old.shard).await?;
    assert!(
        shard::claim(pool, old.shard, "owner-b", &[1], 30_000)
            .await?
            .is_none()
    );
    holder.rollback().await?;
    let fresh = shard::claim(pool, old.shard, "owner-b", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("takeover did not acquire shard".into()))?;
    assert_eq!(fresh.shard, old.shard);
    assert_eq!(fresh.lease_no, old.lease_no + 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn failed_writer_ack_is_stale_and_fresh_owner_recovers_late_completion()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run = start(pool, "late-completion").await?;
    let old = super::lease(pool, run, "owner-a").await?;
    super::expire(pool, old.shard).await?;
    let owner_b = shard::claim(pool, old.shard, "owner-b", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("fresh owner missing".into()))?;
    let fresh = runs::view(pool, &owner_b, run)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("fresh run missing".into()))?;
    assert_eq!(fresh.lease_no, old.lease_no + 1);
    let stale_save = Save {
        records: vec![scarlett_runtime::flow::store::types::Record {
            origin: "host".into(),
            body: "{\"stale\":true}".into(),
        }],
        ..Save::default()
    };
    assert!(!turn::save(pool, &old, &stale_save).await?);
    let first_save = Save {
        records: vec![scarlett_runtime::flow::store::types::Record {
            origin: "host".into(),
            body: "{\"recovered\":true}".into(),
        }],
        ..Save::default()
    };
    assert!(turn::save(pool, &fresh, &first_save).await?);
    let fresh = runs::view(pool, &owner_b, run)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("fresh run missing after save".into()))?;
    assert_eq!(fresh.next_seq, 1);
    assert!(!turn::save(pool, &old, &stale_save).await?);
    let current = runs::view(pool, &owner_b, run).await?;
    assert!(current.is_some());
    Ok(())
}
