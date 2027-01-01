use scarlett_runtime::flow::store::{
    expiry, inbox, shard, steps, timers,
    types::{Repeat, StepClaim, StepKey},
};
use sqlx::{PgPool, Row, types::Uuid};

async fn queued(
    pool: &PgPool,
    key: &str,
    firing: i64,
    repeat: Repeat,
) -> Result<Uuid, sqlx::Error> {
    let run_id =
        crate::seed_run(pool, "repeat-tests", key, r#"{"nodes":[]}"#, 1, "{}", None).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
         VALUES ($1, 0, $2, 0, $3, 'repeat', 'machine-a', $4, $5)",
    )
    .bind(run_id)
    .bind(firing)
    .bind(shard)
    .bind(repeat.as_str())
    .bind(super::pack("{\"input\":true}"))
    .execute(pool)
    .await?;
    Ok(run_id)
}

async fn expire(pool: &PgPool, run_id: Uuid, firing: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE flow.step
         SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = 0 AND firing = $2 AND attempt = 0",
    )
    .bind(run_id)
    .bind(firing)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore]
async fn safe_expiry_requeues_and_claim_no_advances() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = queued(pool, "safe-expiry", 1, Repeat::Safe).await?;
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    shard::claim(pool, shard_id, "repeat-owner", &[1], 30_000).await?;
    let first = steps::claim(pool, "repeat", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing first claim".into()))?;
    assert_eq!(first.repeat, Repeat::Safe);
    assert_eq!(first.claim_no, 1);
    expire(pool, run_id, 1).await?;
    assert!(
        steps::claim(pool, "repeat", "machine-a", "worker-b", 30_000)
            .await?
            .is_none()
    );
    assert_eq!(expiry::sweep(pool, 10).await?, 1);
    let reclaimed = sqlx::query("SELECT execution, firing, attempt, state, claim_no, repeat FROM flow.step WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(reclaimed.try_get::<i32, _>("execution")?, 0);
    assert_eq!(reclaimed.try_get::<i64, _>("firing")?, 1);
    assert_eq!(reclaimed.try_get::<i32, _>("attempt")?, 0);
    assert_eq!(reclaimed.try_get::<String, _>("state")?, "queued");
    assert_eq!(reclaimed.try_get::<i64, _>("claim_no")?, 1);
    assert_eq!(reclaimed.try_get::<String, _>("repeat")?, "safe");
    let second = steps::claim(pool, "repeat", "machine-a", "worker-b", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing requeued claim".into()))?;
    assert_eq!(second.repeat, Repeat::Safe);
    assert_eq!(second.claim_no, 2);
    assert!(!steps::complete(pool, &first, r#"{"stale":true}"#).await?);
    assert!(steps::complete(pool, &second, r#"{"ok":true}"#).await?);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:1:0'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn safe_expiry_preserves_timeout_until_due() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = queued(pool, "safe-timeout-reclaim", 5, Repeat::Safe).await?;
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    let shard_fence = shard::claim(pool, shard_id, "repeat-owner", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing shard fence".into()))?;
    let lease = super::lease(pool, run_id, "repeat-owner").await?;
    let first = steps::claim(pool, "repeat", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing timeout claim".into()))?;
    sqlx::query(
        "INSERT INTO flow.timer (run_id, shard, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, 0, 5, 0, 'timeout', clock_timestamp() + interval '1 hour')",
    )
    .bind(run_id)
    .bind(lease.shard)
    .execute(pool)
    .await?;
    expire(pool, run_id, 5).await?;
    assert_eq!(expiry::sweep(pool, 10).await?, 1);
    let before: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc> = sqlx::query_scalar(
        "SELECT due_at FROM flow.timer WHERE run_id = $1 AND execution = 0 AND firing = 5 AND attempt = 0 AND kind = 'timeout'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    let second = steps::claim(pool, "repeat", "machine-a", "worker-b", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing timeout reclaim".into()))?;
    assert_eq!(second.claim_no, 2);
    let after: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc> = sqlx::query_scalar(
        "SELECT due_at FROM flow.timer WHERE run_id = $1 AND execution = 0 AND firing = 5 AND attempt = 0 AND kind = 'timeout'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(after, before);
    assert!(!steps::complete(pool, &first, r#"{"late":true}"#).await?);
    sqlx::query(
        "UPDATE flow.timer SET due_at = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = 0 AND firing = 5 AND attempt = 0 AND kind = 'timeout'",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    let shard_lease = shard_fence;
    let due = timers::due(pool, &shard_lease, 10).await?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0.firing, 5);
    assert_eq!(due[0].1, "timeout");
    let lease = super::lease(pool, run_id, "repeat-owner").await?;
    let save = scarlett_runtime::flow::store::types::Save {
        records: vec![scarlett_runtime::flow::store::types::Record {
            origin: "engine".into(),
            body: "{\"kind\":\"timeout\",\"execution\":0,\"firing\":5,\"attempt\":0}".into(),
        }],
        fired: vec![(5, 0, "timeout".into())],
        ..Default::default()
    };
    assert!(scarlett_runtime::flow::store::turn::save(pool, &lease, &save).await?);
    let records: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1 AND execution = 0")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(records, 1);
    assert!(timers::due(pool, &shard_lease, 10).await?.is_empty());
    assert!(!steps::complete(pool, &second, r#"{"late":true}"#).await?);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn check_first_expiry_requeues_for_external_lookup() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = queued(pool, "check-first-expiry", 2, Repeat::CheckFirst).await?;
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    shard::claim(pool, shard_id, "repeat-owner", &[1], 30_000).await?;
    let claim = steps::claim(pool, "repeat", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing claim".into()))?;
    expire(pool, run_id, 2).await?;
    assert_eq!(expiry::sweep(pool, 10).await?, 1);
    let queued_again = sqlx::query("SELECT execution, firing, attempt, state, claim_no, repeat FROM flow.step WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(queued_again.try_get::<i32, _>("execution")?, 0);
    assert_eq!(queued_again.try_get::<i64, _>("firing")?, 2);
    assert_eq!(queued_again.try_get::<i32, _>("attempt")?, 0);
    assert_eq!(queued_again.try_get::<String, _>("state")?, "queued");
    assert_eq!(queued_again.try_get::<i64, _>("claim_no")?, 1);
    assert_eq!(queued_again.try_get::<String, _>("repeat")?, "check_first");
    assert_eq!(expiry::sweep(pool, 10).await?, 0);
    let second = steps::claim(pool, "repeat", "machine-a", "worker-b", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing check-first takeover".into()))?;
    assert_eq!(second.repeat, Repeat::CheckFirst);
    assert_eq!(second.claim_no, 2);
    let step =
        sqlx::query("SELECT state, claim_no FROM flow.step WHERE run_id = $1 AND firing = 2")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(step.try_get::<String, _>("state")?, "running");
    assert_eq!(step.try_get::<i64, _>("claim_no")?, second.claim_no);
    assert!(steps::complete(pool, &second, r#"{"ok":true}"#).await?);
    assert!(!steps::complete(pool, &claim, r#"{"late":true}"#).await?);
    let rows = sqlx::query(
        "SELECT body, dedupe_key FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'step:0:2:0'",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].try_get::<String, _>("dedupe_key")?, "step:0:2:0");
    assert!(!super::unpack(&rows[0].try_get::<Vec<u8>, _>("body")?).contains("uncertain"));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn never_expiry_settles_uncertain_without_stale_result() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = queued(pool, "never-expiry", 3, Repeat::Never).await?;
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    shard::claim(pool, shard_id, "repeat-owner", &[1], 30_000).await?;
    let claim = steps::claim(pool, "repeat", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing claim".into()))?;
    assert_eq!(claim.claim_no, 1);
    expire(pool, run_id, 3).await?;
    assert_eq!(expiry::sweep(pool, 10).await?, 1);
    let settled = sqlx::query("SELECT execution, firing, attempt, state, claim_no, repeat FROM flow.step WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(settled.try_get::<i32, _>("execution")?, 0);
    assert_eq!(settled.try_get::<i64, _>("firing")?, 3);
    assert_eq!(settled.try_get::<i32, _>("attempt")?, 0);
    assert_eq!(settled.try_get::<String, _>("state")?, "done");
    assert_eq!(settled.try_get::<i64, _>("claim_no")?, claim.claim_no);
    assert_eq!(settled.try_get::<String, _>("repeat")?, "never");
    assert_eq!(expiry::sweep(pool, 10).await?, 0);
    let step =
        sqlx::query("SELECT state, claim_no FROM flow.step WHERE run_id = $1 AND firing = 3")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(step.try_get::<String, _>("state")?, "done");
    assert_eq!(step.try_get::<i64, _>("claim_no")?, claim.claim_no);
    assert!(!steps::complete(pool, &claim, r#"{"stale":true}"#).await?);
    let invalid = inbox::send(pool, run_id, "step:0:3:0", r#"{"stale":true}"#).await;
    assert!(matches!(invalid, Err(sqlx::Error::Protocol(_))));
    let rows: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:3:0'",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(rows.len(), 1);
    let body = super::unpack(&rows[0]);
    assert!(body.contains("uncertain"));
    assert!(body.contains("\"execution\":0"));
    assert!(body.contains("\"firing\":3"));
    assert!(body.contains("\"attempt\":0"));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn check_first_fifth_loss_settles_worker_lost_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = queued(pool, "check-first-prior-claims", 4, Repeat::CheckFirst).await?;
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    shard::claim(pool, shard_id, "repeat-owner", &[1], 30_000).await?;
    let mut previous = None;
    for index in 0..5 {
        let claim = steps::claim(
            pool,
            "repeat",
            "machine-a",
            &format!("check-first-worker-{index}"),
            30_000,
        )
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing check-first claim".into()))?;
        assert_eq!(claim.repeat, Repeat::CheckFirst);
        assert_eq!(claim.claim_no, index + 1);
        if let Some(old) = previous.take() {
            assert!(!steps::complete(pool, &old, r#"{"late":true}"#).await?);
        }
        expire(pool, run_id, 4).await?;
        assert_eq!(expiry::sweep(pool, 10).await?, 1);
        previous = Some(claim);
    }
    let fifth = previous.ok_or_else(|| sqlx::Error::Protocol("missing fifth claim".into()))?;
    assert!(
        steps::claim(
            pool,
            "repeat",
            "machine-a",
            "check-first-worker-six",
            30_000
        )
        .await?
        .is_none()
    );
    assert_eq!(expiry::sweep(pool, 10).await?, 0);
    assert!(!steps::complete(pool, &fifth, r#"{"late":true}"#).await?);
    let rows: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:4:0'",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(rows.len(), 1);
    let body = super::unpack(&rows[0]);
    assert!(body.contains("worker_lost"));
    assert!(!body.contains("uncertain"));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn never_remote_dispatch_at_fifth_claim_is_uncertain_and_safe_is_worker_lost()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let never = queued(pool, "never-remote-fifth", 5, Repeat::Never).await?;
    let safe = queued(pool, "safe-remote-fifth", 6, Repeat::Safe).await?;
    for (run_id, firing) in [(never, 5_i64), (safe, 6_i64)] {
        sqlx::query(
            "UPDATE flow.step
             SET state = 'running', claim_no = 5, claimed_by = 'remote-worker',
                 claim_until = clock_timestamp() - interval '1 second'
             WHERE run_id = $1 AND execution = 0 AND firing = $2 AND attempt = 0",
        )
        .bind(run_id)
        .bind(firing)
        .execute(pool)
        .await?;
    }

    assert_eq!(expiry::sweep(pool, 10).await?, 2);
    assert_eq!(expiry::sweep(pool, 10).await?, 0);

    for (run_id, firing, repeat) in [(never, 5_i64, "never"), (safe, 6_i64, "safe")] {
        let row = sqlx::query("SELECT state, claim_no, repeat FROM flow.step WHERE run_id = $1 AND execution = 0 AND firing = $2 AND attempt = 0")
            .bind(run_id)
            .bind(firing)
            .fetch_one(pool)
            .await?;
        assert_eq!(row.try_get::<String, _>("state")?, "done");
        assert_eq!(row.try_get::<i64, _>("claim_no")?, 5);
        assert_eq!(row.try_get::<String, _>("repeat")?, repeat);
    }

    assert!(
        steps::claim(pool, "repeat", "machine-a", "next-worker", 30_000)
            .await?
            .is_none()
    );
    for (run_id, firing, expected, repeat) in [
        (never, 5_i64, "uncertain", Repeat::Never),
        (safe, 6_i64, "worker_lost", Repeat::Safe),
    ] {
        let rows: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2")
                .bind(run_id)
                .bind(format!("step:0:{firing}:0"))
                .fetch_all(pool)
                .await?;
        assert_eq!(rows.len(), 1);
        let body = super::unpack(&rows[0]);
        assert!(body.contains(expected));
        assert!(!body.contains(if expected == "uncertain" {
            "worker_lost"
        } else {
            "uncertain"
        }));
        let claim = StepClaim {
            key: StepKey {
                run_id,
                execution: 0,
                firing,
                attempt: 0,
            },
            claim_no: 5,
            owner: "remote-worker".into(),
            body: "{\"input\":true}".into(),
            signal: None,
            repeat,
        };
        assert!(!steps::complete(pool, &claim, r#"{"late":true}"#).await?);
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn check_first_reclaim_cannot_outlive_due_timeout() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = queued(pool, "check-first-timeout-race", 7, Repeat::CheckFirst).await?;
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    let shard_lease = shard::claim(pool, shard_id, "repeat-owner", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing shard fence".into()))?;
    let lease = super::lease(pool, run_id, "repeat-owner").await?;
    let first = steps::claim(pool, "repeat", "machine-a", "worker-a", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing first claim".into()))?;
    sqlx::query(
        "INSERT INTO flow.timer (run_id, shard, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, 0, 7, 0, 'timeout', clock_timestamp() + interval '1 hour')",
    )
    .bind(run_id)
    .bind(shard_id)
    .execute(pool)
    .await?;
    expire(pool, run_id, 7).await?;
    assert_eq!(expiry::sweep(pool, 10).await?, 1);
    let second = steps::claim(pool, "repeat", "machine-a", "worker-b", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing reclaimed claim".into()))?;
    assert_eq!(second.claim_no, 2);
    assert!(!steps::complete(pool, &first, r#"{"stale":"claim1"}"#).await?);
    sqlx::query(
        "UPDATE flow.timer SET due_at = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = 0 AND firing = 7 AND attempt = 0 AND kind = 'timeout'",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    let due = timers::due(pool, &shard_lease, 10).await?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0.firing, 7);
    assert_eq!(due[0].1, "timeout");
    assert!(!steps::complete(pool, &second, r#"{"stale":"claim2"}"#).await?);
    let applied: Vec<i64> =
        sqlx::query_scalar("SELECT inbox_id FROM flow.inbox WHERE run_id = $1 ORDER BY inbox_id")
            .bind(run_id)
            .fetch_all(pool)
            .await?;
    let save = scarlett_runtime::flow::store::types::Save {
        applied,
        records: vec![scarlett_runtime::flow::store::types::Record {
            origin: "engine".into(),
            body: r#"{"kind":"timeout","execution":0,"firing":7,"attempt":0}"#.into(),
        }],
        finish: Some(("failed".into(), r#"{"class":"timed_out"}"#.into())),
        fired: vec![(7, 0, "timeout".into())],
        ..Default::default()
    };
    assert!(scarlett_runtime::flow::store::turn::save(pool, &lease, &save).await?);
    let terminal: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.record WHERE run_id = $1 AND execution = 0 AND body LIKE '%\"kind\":\"timeout\"%'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(terminal, 1);
    let stale: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:7:0'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(stale, 0);
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    assert_eq!(status, "failed");
    assert!(!scarlett_runtime::flow::store::turn::save(pool, &lease, &save).await?);
    Ok(())
}
