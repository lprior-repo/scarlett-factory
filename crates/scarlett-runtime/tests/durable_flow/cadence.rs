use scarlett_runtime::flow::store::{
    recovery, runs, turn,
    types::{Lease, Record, Save},
};
use sqlx::PgPool;
use uuid::Uuid;

async fn started(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, "cadence", "multiple-turns", "{}", 1, "{}", None).await
}

fn records(start: i64, count: i64) -> Vec<Record> {
    (start..start + count)
        .map(|seq| Record {
            origin: "engine".into(),
            body: format!("{{\"seq\":{seq}}}"),
        })
        .collect()
}

fn advanced(lease: &Lease, count: i64) -> Lease {
    Lease {
        shard: lease.shard,
        run_id: lease.run_id,
        execution: lease.execution,
        next_seq: lease.next_seq + count,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
        digest: lease.digest.clone(),
        version: lease.version,
    }
}

async fn save_turn(
    pool: &PgPool,
    lease: &Lease,
    start: i64,
    count: i64,
    snapshot: Option<&[u8]>,
) -> Result<(bool, Lease), sqlx::Error> {
    let records = records(start, count);
    let saved = turn::save(
        pool,
        lease,
        &Save {
            records,
            snapshot: snapshot.map(|state| state.to_vec()),
            ..Save::default()
        },
    )
    .await?;
    Ok((saved, advanced(lease, count)))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cadence_is_relative_and_recovery_preserves_ordered_residual() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = started(pool).await?;
    let mut lease = super::lease(pool, run_id, "cadence-owner").await?;

    let (saved, next) = save_turn(pool, &lease, 0, 500, Some(b"state-500")).await?;
    assert!(saved);
    lease = next;
    let cold = recovery::load(pool, &lease).await?;
    assert_eq!(cold.snapshot.as_deref(), Some(b"state-500".as_slice()));
    assert_eq!(cold.next_seq, 500);
    assert!(cold.tail.is_empty());

    let (saved, next) = save_turn(pool, &lease, 500, 499, None).await?;
    assert!(saved);
    lease = next;
    let cold = recovery::load(pool, &lease).await?;
    assert_eq!(cold.snapshot.as_deref(), Some(b"state-500".as_slice()));
    assert_eq!(cold.next_seq, 500);
    assert!(cold.tail == records(500, 499));

    let (saved, next) = save_turn(pool, &lease, 999, 1, Some(b"state-1000")).await?;
    assert!(saved);
    lease = next;
    let cold = recovery::load(pool, &lease).await?;
    assert_eq!(cold.snapshot.as_deref(), Some(b"state-1000".as_slice()));
    assert_eq!(cold.next_seq, 1000);
    assert!(cold.tail.is_empty());

    let (saved, next) = save_turn(pool, &lease, 1000, 499, None).await?;
    assert!(saved);
    lease = next;
    let cold = recovery::load(pool, &lease).await?;
    assert_eq!(cold.snapshot.as_deref(), Some(b"state-1000".as_slice()));
    assert_eq!(cold.next_seq, 1000);
    assert!(cold.tail == records(1000, 499));

    let (saved, next) = save_turn(pool, &lease, 1499, 1, Some(b"state-1500")).await?;
    assert!(saved);
    lease = next;

    let saved = turn::save(
        pool,
        &lease,
        &Save {
            records: records(1500, 4),
            ..Save::default()
        },
    )
    .await?;
    assert!(saved);
    let lease = advanced(&lease, 4);
    let cold = recovery::load(pool, &lease).await?;
    assert_eq!(cold.snapshot.as_deref(), Some(b"state-1500".as_slice()));
    assert_eq!(cold.next_seq, 1500);
    assert!(cold.tail == records(1500, 4));
    Ok(())
}
