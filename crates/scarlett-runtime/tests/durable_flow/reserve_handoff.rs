use scarlett_runtime::flow::store::{
    takeover, turn,
    types::{QueuedStep, Record, Repeat, Save, ShardLease},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn count(pool: &PgPool, table: &str, run_id: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query(&format!(
        "SELECT count(*) AS n FROM flow.{table} WHERE run_id = $1"
    ))
    .bind(run_id)
    .fetch_one(pool)
    .await?
    .try_get("n")
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn crashed_owner_handoff_reuses_committed_reservation_and_dispatch() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('reserve-handoff', 5, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let run_id = crate::seed_run(
        pool,
        "reserve-handoff",
        "crashed-owner",
        "{}",
        1,
        "{}",
        None,
    )
    .await?;
    let old = super::lease(pool, run_id, "owner-a").await?;
    let pending = scarlett_runtime::flow::store::inbox::pending(pool, &old).await?;
    let start = pending
        .first()
        .ok_or_else(|| sqlx::Error::Protocol("missing start inbox message".into()))?;
    let save = Save {
        applied: vec![start.id],
        records: vec![Record {
            origin: "engine".into(),
            body: "{\"reserved\":5}".into(),
        }],
        steps: vec![QueuedStep {
            firing: 1,
            attempt: 0,
            queue: "cpu".into(),
            body: "{}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::Safe,
        }],
        local: vec![(1, 0)],
        reserve: 5,
        snapshot: None,
        ..Save::default()
    };
    assert!(turn::save(pool, &old, &save).await?);
    super::expire(pool, old.shard).await?;
    let fresh = super::lease(pool, run_id, "owner-b").await?;
    assert_eq!(fresh.lease_no, old.lease_no + 1);
    let fresh_shard = ShardLease {
        shard: fresh.shard,
        lease_no: fresh.lease_no,
        owner: fresh.owner.clone(),
    };
    assert_eq!(takeover::recover(pool, &fresh_shard, 16).await?, 0);
    assert!(!turn::save(pool, &old, &save).await?);
    assert_eq!(count(pool, "record", run_id).await?, 1);
    assert_eq!(count(pool, "step", run_id).await?, 1);
    let reserved: i64 =
        sqlx::query_scalar("SELECT reserved FROM flow.budget WHERE project_id = 'reserve-handoff'")
            .fetch_one(pool)
            .await?;
    assert_eq!(reserved, 5);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step WHERE run_id = $1 AND firing = 1 AND attempt = 0",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(state, "queued");
    Ok(())
}
