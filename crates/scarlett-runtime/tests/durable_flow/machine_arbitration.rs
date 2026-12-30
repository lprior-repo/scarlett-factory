use scarlett_runtime::flow::store::{
    expiry, machines, steps, timers, turn,
    types::{QueuedStep, Record, Repeat, Save, ShardLease, StepClaim, StepKey, Timer},
    waits,
};
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "machine-arbitration";

fn step(firing: i64, queue: &str, machine: &str) -> QueuedStep {
    QueuedStep {
        firing,
        attempt: 1,
        queue: queue.into(),
        machine: machine.into(),
        repeat: Repeat::Safe,
        body: "{}".into(),
    }
}

fn timer(firing: i64, kind: &str, delay_ms: i64) -> Timer {
    Timer {
        firing,
        attempt: 1,
        kind: kind.into(),
        delay_ms,
    }
}

async fn save(pool: &PgPool, run_id: Uuid, body: &str, effects: Save) -> Result<(), sqlx::Error> {
    let lease = super::lease(pool, run_id, "engine").await?;
    let save = Save {
        records: vec![Record {
            origin: "engine".into(),
            body: body.into(),
        }],
        ..effects
    };
    assert!(turn::save(pool, &lease, &save).await?);
    Ok(())
}

async fn sweep_twice(pool: &PgPool) -> Result<(), sqlx::Error> {
    assert!(!machines::heartbeat(pool, "stale").await?);
    sqlx::query(
        "UPDATE flow.machine SET seen_at = clock_timestamp() - interval '11 minutes'
         WHERE machine = 'stale'",
    )
    .execute(pool)
    .await?;
    assert_eq!(machines::sweep(pool, 10).await?, 1);
    assert_eq!(machines::sweep(pool, 10).await?, 0);
    assert_eq!(machines::lost(pool, "stale", 10).await?, 0);
    Ok(())
}

async fn receipts(pool: &PgPool, run_id: Uuid) -> Result<Vec<(String, Vec<u8>)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT dedupe_key, body FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key <> 'start' ORDER BY dedupe_key",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn machine_loss_leaves_due_controls_to_the_engine_and_live_work_answerable()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = crate::seed_run(pool, PROJECT, "deadlines", "{}", 1, "{}", None).await?;
    assert!(!machines::heartbeat(pool, "healthy").await?);
    save(
        pool,
        run,
        r#"{"dispatch":true}"#,
        Save {
            steps: vec![
                step(1, "cpu", "stale"),
                step(2, "remote", "stale"),
                step(3, "cpu", "stale"),
                step(4, "other", "healthy"),
                step(5, "wait", "stale"),
            ],
            timers: vec![timer(1, "timeout", 0), timer(2, "timeout", 60_000)],
            ..Save::default()
        },
    )
    .await?;
    let running = steps::claim(pool, "remote", "stale", "worker", 60_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    save(
        pool,
        run,
        r#"{"cancel":2}"#,
        Save {
            signals: vec![(2, 1, "cancel".into())],
            timers: vec![timer(2, "cancel_grace", 0)],
            ..Save::default()
        },
    )
    .await?;

    sweep_twice(pool).await?;
    assert!(!steps::acknowledge_cancel(pool, &running).await?);
    let retained: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT firing, state, signal FROM flow.step WHERE run_id = $1 ORDER BY firing",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        retained,
        [
            (1, "queued".into(), None),
            (2, "running".into(), Some("cancel".into())),
            (3, "done".into(), None),
            (4, "queued".into(), None),
            (5, "queued".into(), None),
        ]
    );
    let lease = super::lease(pool, run, "engine").await?;
    let shard = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner,
    };
    let key = |firing| StepKey {
        run_id: run,
        execution: 0,
        firing,
        attempt: 1,
    };
    let due = timers::due(pool, &shard, 10).await?;
    assert_eq!(
        due,
        [(key(1), "timeout".into()), (key(2), "cancel_grace".into())]
    );
    save(
        pool,
        run,
        r#"{"timeout":1,"cancel_grace":2}"#,
        Save {
            fired: due
                .into_iter()
                .map(|(key, kind)| (key.firing, key.attempt, kind))
                .collect(),
            ..Save::default()
        },
    )
    .await?;
    let dropped: Vec<i64> = sqlx::query_scalar(
        "SELECT firing FROM flow.step WHERE run_id = $1 AND state = 'dropped' ORDER BY firing",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(dropped, [1, 2]);
    assert_eq!(
        receipts(pool, run).await?,
        [(
            "step:0:3:1".into(),
            super::pack(r#"{"class":"workspace_lost","execution":0,"firing":3,"attempt":1}"#),
        )]
    );
    let healthy = steps::claim(pool, "other", "healthy", "worker", 60_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    assert_eq!(healthy.key, key(4));
    assert!(steps::complete(pool, &healthy, "{}").await?);
    assert!(waits::answer(pool, PROJECT, key(5), r#"{"yes":true}"#).await?);
    Ok(())
}

async fn pending_signals(
    pool: &PgPool,
    machine: &str,
) -> Result<(StepClaim, StepClaim), sqlx::Error> {
    let run = crate::seed_run(pool, PROJECT, machine, "{}", 1, "{}", None).await?;
    save(
        pool,
        run,
        r#"{"dispatch":true}"#,
        Save {
            steps: vec![step(1, "cpu", machine), step(2, "io", machine)],
            ..Save::default()
        },
    )
    .await?;
    let cancel = steps::claim(pool, "cpu", machine, "worker", 60_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    let kill = steps::claim(pool, "io", machine, "worker", 60_000)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    save(
        pool,
        run,
        r#"{"cancel":1,"kill":2}"#,
        Save {
            signals: vec![(1, 1, "cancel".into()), (2, 1, "kill".into())],
            timers: vec![
                timer(1, "cancel_grace", 60_000),
                timer(1, "timeout", 60_000),
            ],
            ..Save::default()
        },
    )
    .await?;
    Ok((cancel, kill))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn machine_loss_matches_expiry_for_pending_cancel_and_kill() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (cancel, kill) = pending_signals(pool, "stale").await?;
    let (expired, _) = pending_signals(pool, "other").await?;
    sweep_twice(pool).await?;
    assert!(!steps::acknowledge_cancel(pool, &cancel).await?);
    assert!(!steps::acknowledge_kill(pool, &kill).await?);
    let lost = receipts(pool, cancel.key.run_id).await?;
    assert_eq!(
        lost,
        [
            (
                "step:0:1:1".into(),
                super::pack(r#"{"class":"cancelled","execution":0,"firing":1,"attempt":1}"#),
            ),
            (
                "step:0:2:1".into(),
                super::pack(r#"{"class":"killed","execution":0,"firing":2,"attempt":1}"#),
            ),
        ]
    );
    sqlx::query(
        "UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND state = 'running'",
    )
    .bind(expired.key.run_id)
    .execute(pool)
    .await?;
    assert_eq!(expiry::sweep(pool, 10).await?, 2);
    assert_eq!(expiry::sweep(pool, 10).await?, 0);
    assert_eq!(receipts(pool, expired.key.run_id).await?, lost);
    let settled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE state = 'done'
         AND claimed_by IS NULL AND claim_until IS NULL",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(settled, 4);
    let remaining: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.timer")
        .fetch_one(pool)
        .await?;
    assert_eq!(remaining, 0);
    Ok(())
}
