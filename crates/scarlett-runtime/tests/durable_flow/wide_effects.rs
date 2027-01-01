use scarlett_runtime::flow::store::{
    turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, Timer},
};
use sqlx::PgPool;

const WIDTH: i64 = 501;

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

fn timer(firing: i64, kind: &str) -> Timer {
    Timer {
        firing,
        attempt: 0,
        kind: kind.into(),
        delay_ms: 30_000,
    }
}

async fn pending_inbox(pool: &PgPool, lease: &Lease) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL ORDER BY inbox_id LIMIT 1",
    )
    .bind(lease.run_id)
    .fetch_one(pool)
    .await
}

async fn count(pool: &PgPool, lease: &Lease, table: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(&format!(
        "SELECT count(*) FROM flow.{table} WHERE run_id = $1"
    ))
    .bind(lease.run_id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn steps_and_their_timeouts_beyond_half_the_cap_are_saved_together() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(pool, "wide-effects", "timeouts", "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run, "wide-effects").await?;
    let save = Save {
        applied: vec![pending_inbox(pool, &lease).await?],
        records: vec![record()],
        steps: (0..WIDTH).map(step).collect(),
        timers: (0..WIDTH).map(|firing| timer(firing, "timeout")).collect(),
        local: (0..WIDTH).map(|firing| (firing, 0)).collect(),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await?);
    assert_eq!(count(pool, &lease, "step").await?, WIDTH);
    assert_eq!(count(pool, &lease, "timer").await?, WIDTH);
    Ok(())
}

#[tokio::test]
async fn cancelling_more_than_half_the_cap_saves_every_signal_and_grace_timer()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(pool, "wide-effects", "cancel", "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run, "wide-effects").await?;
    let first = Save {
        applied: vec![pending_inbox(pool, &lease).await?],
        records: vec![record()],
        steps: (0..WIDTH).map(step).collect(),
        local: (0..WIDTH).map(|firing| (firing, 0)).collect(),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &first).await?);
    let inbox: i64 = sqlx::query_scalar(
        "INSERT INTO flow.inbox (run_id, shard, dedupe_key, body) VALUES ($1, $2, 'cancel', $3) RETURNING inbox_id",
    )
    .bind(lease.run_id)
    .bind(lease.shard)
    .bind(scarlett_runtime::flow::store::codec::pack("{}")?)
    .fetch_one(pool)
    .await?;
    let next = Lease {
        next_seq: 1,
        owner: lease.owner.clone(),
        digest: lease.digest.clone(),
        ..lease
    };
    let second = Save {
        applied: vec![inbox],
        records: vec![record()],
        signals: (0..WIDTH).map(|firing| (firing, 0, "cancel".into())).collect(),
        timers: (0..WIDTH).map(|firing| timer(firing, "cancel_grace")).collect(),
        ..Save::default()
    };
    assert!(turn::save(pool, &next, &second).await?);
    assert_eq!(count(pool, &next, "timer").await?, WIDTH);
    Ok(())
}
