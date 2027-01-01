use scarlett_runtime::flow::store::{
    inbox as inbox_store, runs, schema, shard, steps, turn, types::*, workspaces,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn start(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, "fencing", key, "{}", 1, "{}", None).await
}

async fn fence(pool: &PgPool, owner: &str) -> Result<ShardLease, sqlx::Error> {
    let id = shard::provision(pool, 1).await?[shard::for_project("fencing") as usize];
    shard::claim(pool, id, owner, &[1], 30_000)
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

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn blocked_save_rejects_expired_fence_without_leaked_effects() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run = start(pool, "blocked-save").await?;
    let owner = fence(pool, "blocked-owner").await?;
    let lease = view(pool, &owner, run).await?;
    let inbox_id = inbox(pool, run).await?;
    let mut blocker = pool.begin().await?;
    sqlx::query("SELECT shard FROM flow.shard WHERE shard = $1 FOR UPDATE")
        .bind(owner.shard)
        .fetch_one(&mut *blocker)
        .await?;
    sqlx::query("UPDATE flow.shard SET lease_until = clock_timestamp() - interval '1 second' WHERE shard = $1")
        .bind(owner.shard)
        .execute(&mut *blocker)
        .await?;
    let blocker_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *blocker)
        .await?;
    let save_pool = pool.clone();
    let save_lease = lease_copy(&lease);
    let mut save = tokio::spawn(async move {
        turn::save(
            &save_pool,
            &save_lease,
            &Save {
                applied: vec![inbox_id],
                records: vec![Record {
                    origin: "host".to_owned(),
                    body: "{\"event\":\"blocked\"}".to_owned(),
                }],
                ..Save::default()
            },
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid <> pg_backend_pid() AND $1 = ANY(pg_blocking_pids(pid)))")
                .bind(blocker_pid)
                .fetch_one(&mut *blocker)
                .await?;
            if waiting {
                return Ok::<(), sqlx::Error>(());
            }
            if save.is_finished() {
                let completed = (&mut save)
                    .await
                    .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??;
                return Err(sqlx::Error::Protocol(
                    format!("save completed before blocking: {completed}").into(),
                ));
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .map_err(|_| sqlx::Error::Protocol("save did not block on shard row".into()))??;
    blocker.commit().await?;
    assert!(
        !save
            .await
            .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))??
    );
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    assert_eq!(records, 0);
    let applied: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NOT NULL",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(applied, 0);
    assert!(!shard::renew(pool, &owner, 30_000).await?);
    let takeover = fence(pool, "takeover-owner").await?;
    assert_eq!(takeover.shard, owner.shard);
    assert_eq!(takeover.lease_no, owner.lease_no + 1);
    assert_eq!(takeover.owner, "takeover-owner");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn ttl_cap_rejects_30_001_and_accepts_30_000() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    shard::provision(pool, 1).await?;
    assert!(shard::claim(pool, 0, "ttl-cap", &[1], 30_001).await.is_err());
    let lease = shard::claim(pool, 0, "ttl-cap", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("shard ttl cap claim missing".into()))?;
    assert!(!shard::renew(pool, &lease, 30_001).await?);
    assert!(shard::renew(pool, &lease, 30_000).await?);
    assert!(steps::claim(pool, "queue", "machine-a", "ttl-cap", 30_001)
        .await
        .is_err());
    assert!(steps::claim(pool, "queue", "machine-a", "ttl-cap", 30_000)
        .await?
        .is_none());
    let step_claim = StepClaim {
        key: StepKey {
            run_id: Uuid::new_v4(),
            execution: 0,
            firing: 0,
            attempt: 0,
        },
        claim_no: 1,
        owner: "ttl-cap".to_owned(),
        body: "{}".to_owned(),
        signal: None,
        repeat: Repeat::Safe,
    };
    assert!(steps::renew(pool, &step_claim, 30_001).await.is_err());
    assert!(steps::renew(pool, &step_claim, 30_000).await?.is_none());
    assert!(workspaces::claim(pool, "sandbox", "machine-a", "ttl-cap", 30_001)
        .await
        .is_err());
    assert!(workspaces::claim(pool, "sandbox", "machine-a", "ttl-cap", 30_000)
        .await?
        .is_none());
    let scope_claim = workspaces::ScopeClaim {
        run_id: Uuid::new_v4(),
        execution: 0,
        scope: 0,
        instance: 0,
        machine: "machine-a".to_owned(),
        owner: "ttl-cap".to_owned(),
        claim_no: 1,
        state: "acquiring".to_owned(),
        sandbox_ref: None,
    };
    assert!(workspaces::renew(pool, &scope_claim, 30_001).await.is_err());
    assert!(!workspaces::renew(pool, &scope_claim, 30_000).await?);
    Ok(())
}
