use scarlett_runtime::flow::store::{
    runs, schema, shard, takeover, turn,
    types::{Save, ShardLease},
};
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

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_recovers_bounded_stale_local_batch_exactly_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = start(pool, "bounded-batch").await?;
    let old = super::lease(pool, run, "owner-a").await?;
    sqlx::query("INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, local_lease, claim_no, claimed_by) SELECT $1, 0, n, 0, $2, 'owner-handoff', '', CASE n % 3 WHEN 1 THEN 'safe' WHEN 2 THEN 'check_first' ELSE 'never' END, decode('7b2276616c7565223a747275657d', 'hex'), 'running', $3, 1, 'owner-a' FROM generate_series(1, 513) AS g(n)")
        .bind(run).bind(old.shard).bind(old.lease_no).execute(pool).await?;
    super::expire(pool, old.shard).await?;
    let current = super::lease(pool, run, "owner-b").await?;
    let current = ShardLease {
        shard: current.shard,
        lease_no: current.lease_no,
        owner: current.owner,
    };
    assert_eq!(takeover::recover(pool, &current, 512).await?, 512);
    assert_eq!(takeover::recover(pool, &current, 512).await?, 1);
    assert_eq!(takeover::recover(pool, &current, 512).await?, 0);
    let states: Vec<(String, String, i64)> = sqlx::query_as("SELECT repeat, state, count(*) FROM flow.step WHERE run_id = $1 GROUP BY repeat, state ORDER BY repeat, state").bind(run).fetch_all(pool).await?;
    assert_eq!(
        states,
        vec![
            ("check_first".into(), "queued".into(), 171),
            ("never".into(), "done".into(), 171),
            ("safe".into(), "queued".into(), 171)
        ]
    );
    let (inbox_count, distinct_keys, uncertain_count): (i64, i64, i64) = sqlx::query_as("SELECT count(*), count(DISTINCT dedupe_key), count(*) FILTER (WHERE body = $2) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'step:%'").bind(run).bind(super::pack("{\"class\":\"uncertain\",\"execution\":0,\"firing\":3,\"attempt\":0}")).fetch_one(pool).await?;
    assert_eq!((inbox_count, distinct_keys, uncertain_count), (171, 171, 1));
    let uncertain_rows: Vec<(String, Vec<u8>)> = sqlx::query_as("SELECT dedupe_key, body FROM flow.inbox WHERE run_id = $1 AND dedupe_key ~ '^step:[0-9]+:[0-9]+:[0-9]+$' AND body LIKE $2")
        .bind(run)
        .bind(b"%uncertain%".to_vec())
        .fetch_all(pool)
        .await?;
    assert_eq!(uncertain_rows.len(), 171);
    for (key, body) in uncertain_rows {
        let mut fields = key.split(':');
        assert_eq!(fields.next(), Some("step"));
        let execution = fields
            .next()
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(-1);
        let firing = fields
            .next()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(-1);
        let attempt = fields
            .next()
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(-1);
        assert!(fields.next().is_none());
        let expected = format!(
            "{{\"class\":\"uncertain\",\"execution\":{execution},\"firing\":{firing},\"attempt\":{attempt}}}"
        );
        assert_eq!(body, super::pack(&expected));
    }
    let key_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:3:0'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(key_count, 1);
    Ok(())
}
