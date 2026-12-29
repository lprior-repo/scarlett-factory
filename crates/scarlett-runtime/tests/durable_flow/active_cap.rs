use scarlett_runtime::flow::store::{
    runs, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, StepKey},
};
use sqlx::{PgPool, Row};

async fn leased(pool: &PgPool, key: &str, owner: &str) -> Result<Lease, sqlx::Error> {
    let run_id = runs::start(pool, "active-cap", key, "{}", 1, "{}", None).await?;
    super::lease(pool, run_id, owner).await
}

async fn inbox(pool: &PgPool, lease: &Lease, key: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO flow.inbox (run_id, shard, dedupe_key, body) VALUES ($1, $2, $3, $4) RETURNING inbox_id",
    )
    .bind(lease.run_id)
    .bind(lease.shard)
    .bind(key)
    .bind(scarlett_runtime::flow::store::codec::pack("{}")?)
    .fetch_one(pool)
    .await
}

fn step(firing: i64) -> QueuedStep {
    QueuedStep {
        firing,
        attempt: 0,
        queue: "cpu".into(),
        body: "{}".into(),
        machine: "machine-a".into(),
        repeat: Repeat::Safe,
    }
}

fn record() -> Record {
    Record {
        origin: "host".into(),
        body: "{}".into(),
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cross_turn_active_step_cap_replaces_completed_step_atomically() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let lease = leased(pool, "cross-turn", "active-cap").await?;
    let first_id: i64 = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id LIMIT 1",
    )
    .bind(lease.run_id)
    .fetch_one(pool)
    .await?;

    let steps = (0..1_000).map(step).collect();
    let first = Save {
        applied: vec![first_id],
        records: vec![record()],
        steps,
        local: (0..1_000).map(|firing| (firing, 0)).collect(),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &first).await?);

    let rejected_id = inbox(pool, &lease, "over-cap").await?;
    let rejected = Save {
        applied: vec![rejected_id],
        records: vec![record()],
        steps: vec![step(1_000)],
        local: vec![(1_000, 0)],
        ..Save::default()
    };
    let next = Lease {
        shard: lease.shard,
        run_id: lease.run_id,
        execution: lease.execution,
        next_seq: 1,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
        digest: lease.digest.clone(),
        version: lease.version,
    };
    assert!(turn::save(pool, &next, &rejected).await.is_err());

    let after_rejection = sqlx::query(
        "SELECT (SELECT count(*) FROM flow.step WHERE run_id = $1) AS total,
                (SELECT count(*) FROM flow.step WHERE run_id = $1 AND state IN ('queued','running')) AS active,
                (SELECT count(*) FROM flow.step WHERE run_id = $1 AND firing = 1000) AS replacement,
                (SELECT count(*) FROM flow.record WHERE run_id = $1) AS records,
                (SELECT next_seq FROM flow.run WHERE run_id = $1) AS next_seq,
                (SELECT applied_at IS NULL FROM flow.inbox WHERE inbox_id = $2) AS pending",
    )
    .bind(lease.run_id)
    .bind(rejected_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(after_rejection.try_get::<i64, _>("total")?, 1_000);
    assert_eq!(after_rejection.try_get::<i64, _>("active")?, 1_000);
    assert_eq!(after_rejection.try_get::<i64, _>("replacement")?, 0);
    assert_eq!(after_rejection.try_get::<i64, _>("records")?, 1);
    assert_eq!(after_rejection.try_get::<i64, _>("next_seq")?, 1);
    assert!(after_rejection.try_get::<bool, _>("pending")?);

    let accepted = Save {
        applied: vec![rejected_id],
        records: vec![record()],
        steps: vec![step(1_000)],
        local: vec![(1_000, 0)],
        completed: vec![(
            StepKey {
                run_id: lease.run_id,
                execution: lease.execution,
                firing: 0,
                attempt: 0,
            },
            1,
        )],
        ..Save::default()
    };
    assert!(turn::save(pool, &next, &accepted).await?);

    let final_state = sqlx::query(
        "SELECT (SELECT count(*) FROM flow.step WHERE run_id = $1) AS total,
                (SELECT count(*) FROM flow.step WHERE run_id = $1 AND state IN ('queued','running')) AS active,
                (SELECT count(*) FROM flow.step WHERE run_id = $1 AND state = 'done') AS done,
                (SELECT count(DISTINCT firing) FROM flow.step WHERE run_id = $1) AS firings,
                (SELECT max(firing) FROM flow.step WHERE run_id = $1) AS max_firing,
                (SELECT count(*) FROM flow.record WHERE run_id = $1) AS records,
                (SELECT next_seq FROM flow.run WHERE run_id = $1) AS next_seq,
                (SELECT applied_at IS NOT NULL FROM flow.inbox WHERE inbox_id = $2) AS applied",
    )
    .bind(lease.run_id)
    .bind(rejected_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(final_state.try_get::<i64, _>("total")?, 1_001);
    assert_eq!(final_state.try_get::<i64, _>("active")?, 1_000);
    assert_eq!(final_state.try_get::<i64, _>("done")?, 1);
    assert_eq!(final_state.try_get::<i64, _>("firings")?, 1_001);
    assert_eq!(final_state.try_get::<i64, _>("max_firing")?, 1_000);
    assert_eq!(final_state.try_get::<i64, _>("records")?, 2);
    assert_eq!(final_state.try_get::<i64, _>("next_seq")?, 2);
    assert!(final_state.try_get::<bool, _>("applied")?);
    Ok(())
}
