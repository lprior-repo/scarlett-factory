use scarlett_runtime::flow::store::types::{Record, Save};
use scarlett_runtime::flow::store::{recovery, runs, turn};
use sqlx::{PgPool, Row};
use uuid::Uuid;

fn records(kind: &str, count: usize) -> Vec<Record> {
    (0..count)
        .map(|index| Record {
            origin: "engine".to_owned(),
            body: format!(r#"{{"kind":"{kind}","index":{index}}}"#),
        })
        .collect()
}

async fn start(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, "snapshot-owner", key, "{}", 1, "{}", None).await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn recovery_load_survives_snapshot_owner_handoff_and_replays_multi_record_turn()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "handoff-tail").await?;
    let first = super::lease(pool, run_id, "owner-a").await?;
    let prefix = records("prefix", 500);
    assert!(
        turn::save(
            pool,
            &first,
            &Save {
                records: prefix,
                snapshot: Some(b"state-at-500".to_vec()),
                ..Save::default()
            },
        )
        .await?
    );
    let first = super::lease(pool, run_id, "owner-a").await?;
    super::expire(pool, first.shard).await?;
    let second = super::lease(pool, run_id, "owner-b").await?;
    let tail = records("tail", 4);
    assert!(
        turn::save(
            pool,
            &second,
            &Save {
                records: tail,
                ..Save::default()
            },
        )
        .await?
    );

    let second = super::lease(pool, run_id, "owner-b").await?;
    let cold = recovery::load(pool, &second).await?;
    assert_eq!(cold.snapshot, Some(b"state-at-500".to_vec()));
    assert_eq!(cold.next_seq, 500);
    assert_eq!(cold.tail, records("tail", 4));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn recovery_load_selects_exact_checksummed_snapshot_without_replaying_prefix()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "exact-snapshot").await?;
    let lease = super::lease(pool, run_id, "snapshot-owner").await?;
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records: records("prefix", 500),
                snapshot: Some(b"exact-state-at-500".to_vec()),
                ..Save::default()
            },
        )
        .await?
    );
    let current = super::lease(pool, run_id, "snapshot-owner").await?;
    let cold = recovery::load(pool, &current).await?;
    assert_eq!(cold.snapshot, Some(b"exact-state-at-500".to_vec()));
    assert_eq!(cold.next_seq, 500);
    assert!(cold.tail.is_empty());
    let row = sqlx::query("SELECT next_seq, state, checksum FROM flow.snapshot WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(row.try_get::<i64, _>("next_seq")?, 500);
    assert_eq!(row.try_get::<Vec<u8>, _>("state")?, b"exact-state-at-500");
    assert_eq!(row.try_get::<Vec<u8>, _>("checksum")?.len(), 32);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn recovery_load_refuses_expired_snapshot_owner() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "expired-owner").await?;
    let lease = super::lease(pool, run_id, "owner-expiring").await?;
    super::expire(pool, lease.shard).await?;
    let error = match recovery::load(pool, &lease).await {
        Ok(_) => return Err(sqlx::Error::Protocol("expired owner was accepted".into())),
        Err(error) => error,
    };
    assert!(error.to_string().contains("stale shard lease"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn recovery_load_discards_corrupt_snapshot_and_replays_authoritative_full_log()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = start(pool, "corrupt-authority").await?;
    let lease = super::lease(pool, run_id, "owner").await?;
    let prefix = records("prefix", 500);
    let tail = records("tail", 3);
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records: prefix,
                snapshot: Some(b"authoritative-state".to_vec()),
                ..Save::default()
            },
        )
        .await?
    );
    let lease = super::lease(pool, run_id, "owner").await?;
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records: tail,
                ..Save::default()
            },
        )
        .await?
    );
    sqlx::query("UPDATE flow.snapshot SET state = $2 WHERE run_id = $1")
        .bind(run_id)
        .bind(b"corrupt-state".as_slice())
        .execute(pool)
        .await?;

    let lease = super::lease(pool, run_id, "owner").await?;
    let cold = recovery::load(pool, &lease).await?;
    assert!(cold.snapshot.is_none());
    assert_eq!(cold.next_seq, 0);
    let mut expected = records("prefix", 500);
    expected.extend(records("tail", 3));
    assert_eq!(cold.tail, expected);
    let row = sqlx::query("SELECT next_seq FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(row.try_get::<i64, _>("next_seq")?, 503);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn recovery_load_rejects_snapshot_transplanted_from_another_live_run()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let foreign_run = start(pool, "foreign-snapshot").await?;
    let foreign_lease = super::lease(pool, foreign_run, "snapshot-owner").await?;
    assert!(
        turn::save(
            pool,
            &foreign_lease,
            &Save {
                records: records("foreign-prefix", 500),
                snapshot: Some(b"foreign-live-state".to_vec()),
                ..Save::default()
            },
        )
        .await?
    );

    let own_run = start(pool, "own-snapshot").await?;
    let own_lease = super::lease(pool, own_run, "snapshot-owner").await?;
    let own_records = records("own-prefix", 500);
    assert!(
        turn::save(
            pool,
            &own_lease,
            &Save {
                records: own_records,
                ..Save::default()
            },
        )
        .await?
    );
    sqlx::query("UPDATE flow.snapshot SET run_id = $2 WHERE run_id = $1")
        .bind(foreign_run)
        .bind(own_run)
        .execute(pool)
        .await?;

    let own_lease = super::lease(pool, own_run, "snapshot-owner").await?;
    let cold = recovery::load(pool, &own_lease).await?;
    assert!(cold.snapshot.is_none());
    assert_eq!(cold.next_seq, 0);
    assert_eq!(cold.tail, records("own-prefix", 500));
    Ok(())
}
