use scarlett_runtime::flow::store::{
    runs, shard, steps, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, StepKey},
    waits,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn run(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    runs::start(pool, "wait-race", key, "{\"nodes\":[]}", 1, "{}", None).await
}

async fn queue(pool: &PgPool, run_id: Uuid, firing: i64) -> Result<StepKey, sqlx::Error> {
    let current: Lease = super::lease(pool, run_id, "queue-owner").await?;
    let save = Save {
        records: vec![Record {
            origin: "engine".to_owned(),
            body: format!("{{\"event\":\"wait_started\",\"firing\":{firing}}}"),
        }],
        steps: vec![QueuedStep {
            firing,
            attempt: 0,
            queue: "wait".to_owned(),
            body: "{}".to_owned(),
            machine: "none".to_owned(),
            repeat: Repeat::Never,
        }],
        ..Save::default()
    };
    assert!(turn::save(pool, &current, &save).await?);
    Ok(StepKey {
        run_id,
        execution: 0,
        firing,
        attempt: 0,
    })
}

async fn cancel(pool: &PgPool, run_id: Uuid, firing: i64) -> Result<(), sqlx::Error> {
    let current: Lease = super::lease(pool, run_id, "queue-owner").await?;
    let save = Save {
        records: vec![Record {
            origin: "engine".to_owned(),
            body: format!("{{\"event\":\"wait_cancelled\",\"firing\":{firing}}}"),
        }],
        signals: vec![(firing, 0, "cancel".to_owned())],
        ..Save::default()
    };
    assert!(turn::save(pool, &current, &save).await?);
    Ok(())
}

async fn state(pool: &PgPool, key: StepKey) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT state FROM flow.step WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore]
async fn cancel_then_answer_has_one_cancelled_outcome() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let key = queue(&db.pool, run(&db.pool, "cancel-first").await?, 1).await?;
    cancel(&db.pool, key.run_id, key.firing).await?;

    assert!(!waits::answer(&db.pool, "wait-race", key, "{\"answer\":1}").await?);
    assert_eq!(state(&db.pool, key).await?, "dropped");
    let shard = shard::for_project("wait-race");
    assert!(shard >= 0 && shard < 64);
    assert!(
        steps::claim(&db.pool, "wait", "none", "step-worker", 30_000)
            .await?
            .is_none()
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE shard = $1 AND run_id = $2 AND dedupe_key = $3",
    )
    .bind(shard)
    .bind(key.run_id)
    .bind("step:0:1:0")
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn answer_then_cancel_has_one_answered_outcome() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let key = queue(&db.pool, run(&db.pool, "answer-first").await?, 2).await?;

    assert!(waits::answer(&db.pool, "wait-race", key, "{\"answer\":2}").await?);
    cancel(&db.pool, key.run_id, key.firing).await?;
    assert!(!waits::answer(&db.pool, "wait-race", key, "{\"answer\":3}").await?);
    assert_eq!(state(&db.pool, key).await?, "done");
    assert!(
        steps::claim(&db.pool, "wait", "none", "step-worker", 30_000)
            .await?
            .is_none()
    );
    let rows = sqlx::query(
        "SELECT body FROM flow.inbox WHERE shard = $1 AND run_id = $2 AND dedupe_key = $3",
    )
    .bind(shard::for_project("wait-race"))
    .bind(key.run_id)
    .bind("step:0:2:0")
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(rows.len(), 1);
    let body: Vec<u8> = rows[0].try_get("body")?;
    assert_eq!(super::unpack(&body), "{\"answer\":2}");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn competing_answers_have_exactly_one_outcome_and_no_worker() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let key = queue(&db.pool, run(&db.pool, "duplicate-answer").await?, 3).await?;
    let (first, second) = tokio::join!(
        waits::answer(&db.pool, "wait-race", key, "{\"answer\":10}"),
        waits::answer(&db.pool, "wait-race", key, "{\"answer\":11}"),
    );
    let first = first?;
    let second = second?;
    assert_ne!(first, second);
    assert_eq!(state(&db.pool, key).await?, "done");
    assert!(
        steps::claim(&db.pool, "wait", "none", "step-worker", 30_000)
            .await?
            .is_none()
    );
    let rows = sqlx::query(
        "SELECT body FROM flow.inbox WHERE shard = $1 AND run_id = $2 AND dedupe_key = $3",
    )
    .bind(shard::for_project("wait-race"))
    .bind(key.run_id)
    .bind("step:0:3:0")
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(rows.len(), 1);
    let body: Vec<u8> = rows[0].try_get("body")?;
    let body = super::unpack(&body);
    let expected = if first {
        "{\"answer\":10}"
    } else {
        "{\"answer\":11}"
    };
    assert_eq!(body, expected);
    Ok(())
}
