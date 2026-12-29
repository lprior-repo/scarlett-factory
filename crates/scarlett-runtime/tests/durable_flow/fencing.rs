use scarlett_runtime::flow::store::{inbox as inbox_store, runs, schema, shard, turn, types::*};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn start(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, "fencing", key, "{}", 1, "{}", None).await
}

async fn fence(pool: &PgPool, owner: &str) -> Result<ShardLease, sqlx::Error> {
    shard::claim(pool, shard::for_project("fencing"), owner, &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard claim missing".into()))
}

async fn view(pool: &PgPool, lease: &ShardLease, run: Uuid) -> Result<Lease, sqlx::Error> {
    runs::view(pool, lease, run)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("run view missing".into()))
}

async fn inbox(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id LIMIT 1")
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn expire(pool: &PgPool, shard: i16) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE flow.shard SET lease_until = now() - interval '1 second' WHERE shard = $1")
        .bind(shard)
        .execute(pool)
        .await
        .map(|_| ())
}

fn lease_copy(lease: &Lease) -> Lease {
    Lease {
        run_id: lease.run_id,
        execution: lease.execution,
        next_seq: lease.next_seq,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
        digest: lease.digest.clone(),
        version: lease.version,
        shard: lease.shard,
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn shard_claim_is_exclusive_and_stale_fence_cannot_save_or_renew() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run = start(pool, "exclusive").await?;
    let owner = fence(pool, "owner-a").await?;
    assert!(
        shard::claim(pool, owner.shard, "owner-b", &[1], 30_000)
            .await?
            .is_none()
    );
    let lease = view(pool, &owner, run).await?;
    let mut stale = lease_copy(&lease);
    stale.lease_no += 1;
    let stale_shard = ShardLease {
        shard: owner.shard,
        lease_no: owner.lease_no + 1,
        owner: owner.owner.clone(),
    };
    assert!(!shard::renew(pool, &stale_shard, 30_000).await?);
    assert!(
        !turn::save(
            pool,
            &stale,
            &Save {
                records: vec![Record {
                    origin: "host".to_owned(),
                    body: "{\"stale\":true}".to_owned()
                }],
                ..Save::default()
            }
        )
        .await?
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn expired_shard_reclaims_without_new_inbox() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run = start(pool, "takeover").await?;
    let first = fence(pool, "owner-a").await?;
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    expire(pool, first.shard).await?;
    let second = fence(pool, "owner-b").await?;
    assert_eq!(second.shard, first.shard);
    assert_eq!(second.lease_no, first.lease_no + 1);
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    assert_eq!(after, before);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn save_batch_rejects_one_stale_fence_without_effects_in_both_orders()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let owner = fence(pool, "batch-owner").await?;
    for (index, stale_second) in [false, true].into_iter().enumerate() {
        let first_run = start(pool, &format!("batch-{index}-first")).await?;
        let second_run = start(pool, &format!("batch-{index}-second")).await?;
        let first = view(pool, &owner, first_run).await?;
        let second = view(pool, &owner, second_run).await?;
        let first_id = inbox(pool, first_run).await?;
        let second_id = inbox(pool, second_run).await?;
        let mut stale = lease_copy(&second);
        stale.lease_no += 1;
        let first_save = Save {
            applied: vec![first_id],
            records: vec![Record {
                origin: "host".to_owned(),
                body: "{\"batch\":1}".to_owned(),
            }],
            ..Save::default()
        };
        let second_save = Save {
            applied: vec![second_id],
            records: vec![Record {
                origin: "host".to_owned(),
                body: "{\"batch\":2}".to_owned(),
            }],
            ..Save::default()
        };
        let result = if stale_second {
            turn::save_batch(pool, &[(&first, &first_save), (&stale, &second_save)]).await?
        } else {
            turn::save_batch(pool, &[(&stale, &second_save), (&first, &first_save)]).await?
        };
        assert!(!result);
        let applied: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM flow.inbox WHERE run_id IN ($1, $2) AND applied_at IS NOT NULL",
        )
        .bind(first_run)
        .bind(second_run)
        .fetch_one(pool)
        .await?;
        assert_eq!(applied, 0);
        let records: i64 =
            sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id IN ($1, $2)")
                .bind(first_run)
                .bind(second_run)
                .fetch_one(pool)
                .await?;
        assert_eq!(records, 0);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn same_owner_takeover_stale_cursor_cannot_add_effects() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run = start(pool, "same-owner-cursor").await?;
    let owner = fence(pool, "reused-owner").await?;
    let old = view(pool, &owner, run).await?;
    expire(pool, owner.shard).await?;
    let reused = fence(pool, "reused-owner").await?;
    assert_eq!(reused.owner, owner.owner);
    assert_eq!(reused.lease_no, owner.lease_no + 1);
    let current = view(pool, &reused, run).await?;
    let first_id = inbox(pool, run).await?;
    assert!(
        turn::save(
            pool,
            &current,
            &Save {
                applied: vec![first_id],
                records: vec![Record {
                    origin: "host".to_owned(),
                    body: "{\"committed\":true}".to_owned()
                }],
                ..Save::default()
            }
        )
        .await?
    );
    assert!(
        !turn::save(
            pool,
            &old,
            &Save {
                records: vec![Record {
                    origin: "host".to_owned(),
                    body: "{\"obsolete\":true}".to_owned()
                }],
                ..Save::default()
            }
        )
        .await?
    );
    assert!(inbox_store::send(pool, run, "cursor-second", "{\"second\":true}").await?);
    let after = view(pool, &reused, run).await?;
    let second_id = inbox(pool, run).await?;
    let mut stale_cursor = lease_copy(&after);
    stale_cursor.next_seq -= 1;
    assert!(
        !turn::save(
            pool,
            &stale_cursor,
            &Save {
                applied: vec![second_id],
                records: vec![Record {
                    origin: "host".to_owned(),
                    body: "{\"stale_cursor\":true}".to_owned()
                }],
                ..Save::default()
            }
        )
        .await?
    );
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    assert_eq!(records, 1);
    let applied: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'cursor-second' AND applied_at IS NOT NULL")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(applied, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_version_and_digest_save_refused_valid_fence_remains() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run = start(pool, "identity").await?;
    let owner = fence(pool, "owner").await?;
    let lease = view(pool, &owner, run).await?;
    let id = inbox(pool, run).await?;
    let mut wrong_version = lease_copy(&lease);
    wrong_version.version += 1;
    assert!(
        !turn::save(
            pool,
            &wrong_version,
            &Save {
                applied: vec![id],
                records: vec![Record {
                    origin: "host".to_owned(),
                    body: "{\"version\":false}".to_owned()
                }],
                ..Save::default()
            }
        )
        .await?
    );
    let mut wrong_digest = lease_copy(&lease);
    wrong_digest.digest = vec![3; 32];
    assert!(
        !turn::save(
            pool,
            &wrong_digest,
            &Save {
                applied: vec![id],
                records: vec![Record {
                    origin: "host".to_owned(),
                    body: "{\"digest\":false}".to_owned()
                }],
                ..Save::default()
            }
        )
        .await?
    );
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                applied: vec![id],
                records: vec![Record {
                    origin: "host".to_owned(),
                    body: "{\"valid\":true}".to_owned()
                }],
                ..Save::default()
            }
        )
        .await?
    );
    let applied: i64 = sqlx::query(
        "SELECT count(*) AS count FROM flow.inbox WHERE inbox_id = $1 AND applied_at IS NOT NULL",
    )
    .bind(id)
    .fetch_one(pool)
    .await?
    .get("count");
    assert_eq!(applied, 1);
    Ok(())
}
