use scarlett_runtime::flow::store::{
    shard, steps, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, StepKey},
    waits,
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn run(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, "wait-race", key, "{\"nodes\":[]}", 1, "{}", None).await
}

async fn queue(pool: &PgPool, run_id: Uuid, firing: i64) -> Result<(StepKey, i16), sqlx::Error> {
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
    let key = StepKey {
        run_id,
        execution: 0,
        firing,
        attempt: 0,
    };
    Ok((key, current.shard))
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
    let (key, shard) = queue(&db.pool, run(&db.pool, "cancel-first").await?, 1).await?;
    cancel(&db.pool, key.run_id, key.firing).await?;

    assert!(!waits::answer(&db.pool, "wait-race", key, "{\"answer\":1}").await?);
    assert_eq!(state(&db.pool, key).await?, "dropped");
    let slot = shard::for_project("wait-race");
    assert!((0..64).contains(&slot));
    assert_eq!(shard, shard::provision(&db.pool, 1).await?[slot as usize]);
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
    let control: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE shard = $1 AND run_id = $2 AND dedupe_key = $3",
    )
    .bind(shard)
    .bind(key.run_id)
    .bind("control:0:1:0")
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(control.len(), 1);
    assert_eq!(
        super::unpack(&control[0]),
        r#"{"class":"cancelled","execution":0,"firing":1,"attempt":0}"#
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn answer_then_cancel_has_one_answered_outcome() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (key, shard) = queue(&db.pool, run(&db.pool, "answer-first").await?, 2).await?;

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
        "SELECT dedupe_key, body FROM flow.inbox
         WHERE shard = $1 AND run_id = $2 AND dedupe_key IN ('step:0:2:0', 'control:0:2:0')",
    )
    .bind(shard)
    .bind(key.run_id)
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].try_get::<String, _>("dedupe_key")?, "step:0:2:0");
    let body: Vec<u8> = rows[0].try_get("body")?;
    assert_eq!(super::unpack(&body), "{\"answer\":2}");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn competing_answers_have_exactly_one_outcome_and_no_worker() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (key, shard) = queue(&db.pool, run(&db.pool, "duplicate-answer").await?, 3).await?;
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
    .bind(shard)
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

#[tokio::test]
#[ignore]
async fn racing_answer_and_cancel_publish_only_the_winning_outcome() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (key, _) = queue(pool, run(pool, "simultaneous").await?, 4).await?;
    let (cancelled, answered) = tokio::join!(
        cancel(pool, key.run_id, key.firing),
        waits::answer(pool, "wait-race", key, r#"{"answer":4}"#),
    );
    cancelled?;
    let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT dedupe_key, body FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key IN ('step:0:4:0', 'control:0:4:0')",
    )
    .bind(key.run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(rows.len(), 1);
    if answered? {
        assert_eq!(state(pool, key).await?, "done");
        assert_eq!(rows[0].0, "step:0:4:0");
        assert_eq!(super::unpack(&rows[0].1), r#"{"answer":4}"#);
    } else {
        assert_eq!(state(pool, key).await?, "dropped");
        assert_eq!(rows[0].0, "control:0:4:0");
        assert_eq!(
            super::unpack(&rows[0].1),
            r#"{"class":"cancelled","execution":0,"firing":4,"attempt":0}"#
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn reserved_control_receipt_fences_replies_and_deduplicates_cancel() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (key, _) = queue(pool, run(pool, "reserved-control").await?, 5).await?;
    let receipt = super::pack(r#"{"class":"cancelled","execution":0,"firing":5,"attempt":0}"#);
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
         SELECT shard, run_id, 'control:0:5:0', $2 FROM flow.run WHERE run_id = $1
         RETURNING inbox_id",
    )
    .bind(key.run_id)
    .bind(&receipt)
    .fetch_one(pool)
    .await?;
    assert!(!waits::answer(pool, "wait-race", key, r#"{"answer":5}"#).await?);
    assert_eq!(state(pool, key).await?, "queued");
    cancel(pool, key.run_id, key.firing).await?;
    assert_eq!(state(pool, key).await?, "dropped");
    let rows: Vec<(i64, Vec<u8>)> = sqlx::query_as(
        "SELECT inbox_id, body FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key IN ('step:0:5:0', 'control:0:5:0')",
    )
    .bind(key.run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(rows, [(id, receipt)]);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn wait_deadlines_that_elapse_behind_the_step_lock_block_replies() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    for (firing, kind) in [(6, "timeout"), (7, "cancel_grace")] {
        let (key, _) = queue(pool, run(pool, kind).await?, firing).await?;
        let mut blocker = pool.begin().await?;
        let pid: i32 = sqlx::query_scalar(
            "SELECT pg_backend_pid() FROM flow.step
             WHERE run_id = $1 AND execution = 0 AND firing = $2 AND attempt = 0 FOR UPDATE",
        )
        .bind(key.run_id)
        .bind(firing)
        .fetch_one(&mut *blocker)
        .await?;
        let reply = waits::answer(pool, "wait-race", key, r#"{"answer":"late"}"#);
        tokio::pin!(reply);
        let blocked = async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS (
                         SELECT 1 FROM pg_stat_activity
                         WHERE datname = current_database() AND $1 = ANY(pg_blocking_pids(pid))
                     )",
                )
                .bind(pid)
                .fetch_one(pool)
                .await?;
                if waiting {
                    return Ok::<_, sqlx::Error>(());
                }
            }
        };
        tokio::select! {
            result = &mut reply => panic!("reply bypassed the locked wait: {result:?}"),
            result = tokio::time::timeout(std::time::Duration::from_secs(3), blocked) => {
                result.expect("reply did not wait for the step lock")?;
            }
        }
        sqlx::query(
            "INSERT INTO flow.timer (run_id, execution, firing, attempt, shard, kind, due_at)
             SELECT run_id, 0, $2, 0, shard, $3, clock_timestamp()
             FROM flow.run WHERE run_id = $1",
        )
        .bind(key.run_id)
        .bind(firing)
        .bind(kind)
        .execute(&mut *blocker)
        .await?;
        blocker.commit().await?;
        assert!(!reply.await?);
        assert!(!waits::answer(pool, "wait-race", key, "{}").await?);
        assert_eq!(state(pool, key).await?, "queued");
        let due: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM flow.timer WHERE run_id = $1 AND due_at <= clock_timestamp()",
        )
        .bind(key.run_id)
        .fetch_all(pool)
        .await?;
        assert_eq!(due, [kind]);
        let outcomes: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM flow.inbox WHERE run_id = $1
             AND (dedupe_key LIKE 'step:%' OR dedupe_key LIKE 'control:%')",
        )
        .bind(key.run_id)
        .fetch_one(pool)
        .await?;
        assert_eq!(outcomes, 0);
    }
    Ok(())
}
