use scarlett_runtime::flow::store::types::{QueuedStep, Record, Repeat, Save};
use scarlett_runtime::flow::store::{expiry, inbox, steps, turn};
use sqlx::Row;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn remote_completion_survives_owner_miss_and_takeover_does_not_repeat()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(pool, "remote-ack", "remote-ack-run", "{}", 1, "{}", None).await?;
    let owner = super::lease(pool, run, "owner-a").await?;
    let start_id: i64 = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;

    assert!(
        turn::save(
            pool,
            &owner,
            &Save {
                applied: vec![start_id],
                records: vec![Record {
                    origin: "engine".to_owned(),
                    body: "{\"kind\":\"remote_started\",\"firing\":17}".to_owned(),
                }],
                steps: vec![QueuedStep {
                    firing: 17,
                    attempt: 0,
                    queue: "remote".to_owned(),
                    body: "{\"input\":true}".to_owned(),
                    machine: "remote-machine".to_owned(),
                    repeat: Repeat::Safe,
                }],
                ..Save::default()
            },
        )
        .await?
    );

    let remote = steps::claim(pool, "remote", "remote-machine", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("remote step was not claimed".into()))?;
    assert!(steps::complete(pool, &remote, "{\"remote\":true}").await?);
    assert!(!steps::complete(pool, &remote, "{\"remote\":true}").await?);

    let inbox_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:17:0'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(inbox_count, 1);

    super::expire(pool, owner.shard).await?;
    let takeover = super::lease(pool, run, "owner-b").await?;
    let pending = inbox::pending(pool, &takeover).await?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].body, "{\"remote\":true}");

    assert!(
        steps::claim(pool, "remote", "remote-machine", "worker-b", 30_000)
            .await?
            .is_none()
    );
    assert!(!steps::complete(pool, &remote, "{\"duplicate\":true}").await?);

    let row = sqlx::query(
        "SELECT state, claimed_by, claim_until, count(*) OVER () AS copies
         FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND firing = 17 AND attempt = 0",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "done");
    assert!(row.try_get::<Option<String>, _>("claimed_by")?.is_none());
    assert!(
        row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("claim_until")?
            .is_none()
    );
    assert_eq!(row.try_get::<i64, _>("copies")?, 1);

    let duplicate_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND body = $2")
            .bind(run)
            .bind(super::pack("{\"duplicate\":true}"))
            .fetch_one(pool)
            .await?;
    assert_eq!(duplicate_count, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn remote_completion_rolls_back_on_effect_rejection_and_reclaims_once()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(
        pool,
        "remote-ack-rollback",
        "remote-ack-rollback-run",
        "{}",
        1,
        "{}",
        None,
    )
    .await?;
    let owner = super::lease(pool, run, "owner-a").await?;
    let start_id: i64 = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert!(
        turn::save(
            pool,
            &owner,
            &Save {
                applied: vec![start_id],
                records: vec![Record {
                    origin: "engine".to_owned(),
                    body: "{\"kind\":\"remote_started\",\"firing\":23}".to_owned(),
                }],
                steps: vec![QueuedStep {
                    firing: 23,
                    attempt: 0,
                    queue: "remote".to_owned(),
                    body: "{\"input\":true}".to_owned(),
                    machine: "remote-machine".to_owned(),
                    repeat: Repeat::Safe,
                }],
                ..Save::default()
            },
        )
        .await?
    );

    let claim = steps::claim(pool, "remote", "remote-machine", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("remote step was not claimed".into()))?;
    assert!(
        inbox::send(pool, run, "step:0:23:0", "{\"conflict\":true}")
            .await
            .is_err()
    );
    sqlx::query(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
         SELECT shard, run_id, $2, $3 FROM flow.run WHERE run_id = $1",
    )
    .bind(run)
    .bind("step:0:23:0")
    .bind(super::pack("{\"conflict\":true}"))
    .execute(pool)
    .await?;
    assert!(!steps::complete(pool, &claim, "{\"remote\":true}").await?);

    let row = sqlx::query(
        "SELECT state, claimed_by, claim_until FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND firing = 23 AND attempt = 0",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "running");
    assert_eq!(
        row.try_get::<Option<String>, _>("claimed_by")?,
        Some("worker-a".to_owned())
    );
    assert!(
        row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("claim_until")?
            .is_some()
    );

    sqlx::query("DELETE FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:23:0'")
        .bind(run)
        .execute(pool)
        .await?;
    assert!(steps::complete(pool, &claim, "{\"remote\":true}").await?);
    assert!(!steps::complete(pool, &claim, "{\"remote\":true}").await?);

    let row = sqlx::query(
        "SELECT state, claimed_by, claim_until, count(*) OVER () AS copies FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND firing = 23 AND attempt = 0",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "done");
    assert!(row.try_get::<Option<String>, _>("claimed_by")?.is_none());
    assert!(
        row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("claim_until")?
            .is_none()
    );
    assert_eq!(row.try_get::<i64, _>("copies")?, 1);
    let effects: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:23:0'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(effects, 1);
    let body: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:23:0'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(super::unpack(&body), "{\"remote\":true}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn completed_remote_step_rejects_wrong_attempt_and_ignores_late_cancel()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(
        pool,
        "remote-ack-cancel",
        "remote-ack-cancel-run",
        "{}",
        1,
        "{}",
        None,
    )
    .await?;
    let owner = super::lease(pool, run, "owner-a").await?;
    let start_id: i64 = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert!(
        turn::save(
            pool,
            &owner,
            &Save {
                applied: vec![start_id],
                records: vec![Record {
                    origin: "engine".to_owned(),
                    body: "{\"kind\":\"remote_started\",\"firing\":31}".to_owned(),
                }],
                steps: vec![QueuedStep {
                    firing: 31,
                    attempt: 0,
                    queue: "remote".to_owned(),
                    body: "{\"input\":true}".to_owned(),
                    machine: "remote-machine".to_owned(),
                    repeat: Repeat::Safe,
                }],
                ..Save::default()
            },
        )
        .await?
    );
    let claim = steps::claim(pool, "remote", "remote-machine", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("remote step was not claimed".into()))?;
    assert!(steps::complete(pool, &claim, "{\"remote\":true}").await?);
    let owner = super::lease(pool, run, "owner-a").await?;

    assert!(
        turn::save(
            pool,
            &owner,
            &Save {
                records: vec![Record {
                    origin: "engine".to_owned(),
                    body: "{\"kind\":\"late_cancel\",\"firing\":31}".to_owned(),
                }],
                signals: vec![(31, 0, "cancel".to_owned())],
                ..Save::default()
            },
        )
        .await?
    );
    let owner = super::lease(pool, run, "owner-a").await?;
    assert!(
        turn::save(
            pool,
            &owner,
            &Save {
                records: vec![Record {
                    origin: "engine".to_owned(),
                    body: "{\"kind\":\"wrong_attempt\",\"firing\":31}".to_owned(),
                }],
                signals: vec![(31, 1, "cancel".to_owned())],
                ..Save::default()
            },
        )
        .await
        .is_err()
    );

    let row = sqlx::query(
        "SELECT state, signal FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND firing = 31 AND attempt = 0",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "done");
    assert!(row.try_get::<Option<String>, _>("signal")?.is_none());
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:31:0'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(count, 1);
    let body: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:31:0'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(super::unpack(&body), "{\"remote\":true}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn remote_completion_rejects_stale_same_worker_claim_after_reclaim() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(
        pool,
        "remote-ack-same-worker",
        "remote-ack-same-worker-run",
        "{}",
        1,
        "{}",
        None,
    )
    .await?;
    let owner = super::lease(pool, run, "owner-a").await?;
    let start_id: i64 = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert!(
        turn::save(
            pool,
            &owner,
            &Save {
                applied: vec![start_id],
                records: vec![Record {
                    origin: "engine".to_owned(),
                    body: "{\"kind\":\"remote_started\",\"firing\":41}".to_owned(),
                }],
                steps: vec![QueuedStep {
                    firing: 41,
                    attempt: 0,
                    queue: "remote".to_owned(),
                    body: "{\"input\":true}".to_owned(),
                    machine: "remote-machine".to_owned(),
                    repeat: Repeat::Safe,
                }],
                ..Save::default()
            },
        )
        .await?
    );

    let stale = steps::claim(pool, "remote", "remote-machine", "worker-same", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("remote step was not claimed".into()))?;
    sqlx::query(
        "UPDATE flow.step
         SET claim_until = now() - interval '1 second'
         WHERE run_id = $1 AND execution = 0 AND firing = 41 AND attempt = 0",
    )
    .bind(run)
    .execute(pool)
    .await?;
    assert_eq!(expiry::sweep(pool, 10).await?, 1);
    let fresh = steps::claim(pool, "remote", "remote-machine", "worker-same", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("expired remote step was not reclaimed".into()))?;
    assert_eq!(stale.claim_no, 1);
    assert_eq!(fresh.claim_no, 2);

    assert!(!steps::complete(pool, &stale, "{\"remote\":\"stale\"}").await?);
    assert!(steps::complete(pool, &fresh, "{\"remote\":\"fresh\"}").await?);
    assert!(!steps::complete(pool, &stale, "{\"remote\":\"stale-after\"}").await?);

    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:41:0'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(count, 1);
    let body: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:41:0'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(super::unpack(&body), "{\"remote\":\"fresh\"}");
    Ok(())
}
