use scarlett_runtime::flow::store::{
    expiry, steps, timers, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, ShardLease, StepClaim, StepKey},
};
use sqlx::PgPool;

async fn setup(pool: &PgPool, key: &str, firing: i64) -> Result<(Lease, StepClaim), sqlx::Error> {
    let run_id =
        crate::seed_run(pool, "timeout-race", key, r#"{"nodes":[]}"#, 1, "{}", None).await?;
    let lease = super::lease(pool, run_id, "owner-a").await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, shard, execution, firing, attempt, queue, machine, repeat, body)
         VALUES ($1, $2, 0, $3, 0, 'cpu', 'machine-a', 'safe', $4)",
    )
    .bind(run_id)
    .bind(lease.shard)
    .bind(firing)
    .bind(super::pack(r#"{"work":true}"#))
    .execute(pool)
    .await?;
    let claim = steps::claim(pool, "cpu", "machine-a", "worker-a", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("claim missing".into()))?;
    sqlx::query(
        "UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = 0 AND firing = $2 AND attempt = 0",
    )
    .bind(run_id)
    .bind(firing)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.timer (run_id, shard, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, 0, $3, 0, 'timeout', clock_timestamp() - interval '1 second')",
    )
    .bind(run_id)
    .bind(lease.shard)
    .bind(firing)
    .execute(pool)
    .await?;
    Ok((lease, claim))
}

async fn local_due_setup(pool: &PgPool, key: &str) -> Result<(Lease, StepKey), sqlx::Error> {
    let run_id =
        crate::seed_run(pool, "timeout-race", key, r#"{"nodes":[]}"#, 1, "{}", None).await?;
    let lease = super::lease(pool, run_id, "owner-local").await?;
    let save = Save {
        records: vec![Record {
            origin: "host".into(),
            body: r#"{"local":true}"#.into(),
        }],
        steps: vec![QueuedStep {
            firing: 44,
            attempt: 0,
            queue: "local".into(),
            body: r#"{"work":true}"#.into(),
            machine: String::new(),
            repeat: Repeat::Safe,
        }],
        local: vec![(44, 0)],
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await?);
    let lease = Lease {
        next_seq: lease.next_seq + 1,
        ..lease
    };
    let key = StepKey {
        run_id,
        execution: 0,
        firing: 44,
        attempt: 0,
    };
    sqlx::query(
        "INSERT INTO flow.timer (run_id, shard, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, 0, 44, 0, 'timeout', clock_timestamp() - interval '1 second')",
    )
    .bind(run_id)
    .bind(lease.shard)
    .execute(pool)
    .await?;
    Ok((lease, key))
}

fn shard_lease(lease: &Lease) -> ShardLease {
    ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
    }
}

async fn never_setup(
    pool: &PgPool,
    key: &str,
    firing: i64,
) -> Result<(Lease, StepClaim), sqlx::Error> {
    let run_id =
        crate::seed_run(pool, "timeout-race", key, r#"{"nodes":[]}"#, 1, "{}", None).await?;
    let lease = super::lease(pool, run_id, "owner-never").await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, shard, execution, firing, attempt, queue, machine, repeat, body)
         VALUES ($1, $2, 0, $3, 0, 'cpu', 'machine-never', 'never', $4)",
    )
    .bind(run_id)
    .bind(lease.shard)
    .bind(firing)
    .bind(super::pack(r#"{"work":true}"#))
    .execute(pool)
    .await?;
    let claim = steps::claim(pool, "cpu", "machine-never", "worker-never", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("claim missing".into()))?;
    sqlx::query(
        "UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = 0 AND firing = $2 AND attempt = 0",
    )
    .bind(run_id)
    .bind(firing)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.timer (run_id, shard, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, 0, $3, 0, 'timeout', clock_timestamp() - interval '1 second')",
    )
    .bind(run_id)
    .bind(lease.shard)
    .bind(firing)
    .execute(pool)
    .await?;
    Ok((lease, claim))
}

async fn settle(pool: &PgPool, lease: &Lease, firing: i64) -> Result<bool, sqlx::Error> {
    let save = Save {
        records: vec![Record {
            origin: "engine".into(),
            body: format!(r#"{{"kind":"timeout","firing":{firing}}}"#),
        }],
        fired: vec![(firing, 0, "timeout".into())],
        ..Save::default()
    };
    turn::save(pool, lease, &save).await
}

async fn remote_completion_with_pending_controls(
    pool: &PgPool,
    key: &str,
) -> Result<(), sqlx::Error> {
    let run_id =
        crate::seed_run(pool, "timeout-race", key, r#"{"nodes":[]}"#, 1, "{}", None).await?;
    let lease = super::lease(pool, run_id, "owner-a").await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, shard, execution, firing, attempt, queue, machine, repeat, body)
         VALUES ($1, $2, 0, 45, 0, 'cpu', 'machine-a', 'safe', $3)",
    )
    .bind(run_id)
    .bind(lease.shard)
    .bind(super::pack(r#"{"work":true}"#))
    .execute(pool)
    .await?;
    let claim = steps::claim(pool, "cpu", "machine-a", "remote-worker", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("claim missing".into()))?;
    sqlx::query(
        "INSERT INTO flow.timer (run_id, shard, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, 0, 45, 0, 'timeout', clock_timestamp() + interval '1 hour'),
                ($1, $2, 0, 45, 0, 'cancel_grace', clock_timestamp() + interval '1 hour')",
    )
    .bind(run_id)
    .bind(lease.shard)
    .execute(pool)
    .await?;
    assert!(steps::complete(pool, &claim, r#"{"remote":true}"#).await?);
    let result: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:45:0'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(super::unpack(&result), r#"{"remote":true}"#);
    assert!(
        timers::due(pool, &shard_lease(&lease), 10)
            .await?
            .is_empty()
    );
    let stale_insert = Save {
        records: vec![Record {
            origin: "host".into(),
            body: r#"{"control":"cancel_grace"}"#.into(),
        }],
        timers: vec![scarlett_runtime::flow::store::types::Timer {
            firing: 45,
            attempt: 0,
            kind: "cancel_grace".into(),
            delay_ms: 3_600_000,
        }],
        ..Save::default()
    };
    assert!(!turn::save(pool, &lease, &stale_insert).await?);
    assert!(
        timers::due(pool, &shard_lease(&lease), 10)
            .await?
            .is_empty()
    );
    let stale = Save {
        records: vec![Record {
            origin: "engine".into(),
            body: r#"{"control":"expired"}"#.into(),
        }],
        fired: vec![(45, 0, "timeout".into()), (45, 0, "cancel_grace".into())],
        ..Save::default()
    };
    assert!(!turn::save(pool, &lease, &stale).await?);
    Ok(())
}

async fn cancel_grace_race(pool: &PgPool, key: &str) -> Result<(), sqlx::Error> {
    let run_id =
        crate::seed_run(pool, "timeout-race", key, r#"{"nodes":[]}"#, 1, "{}", None).await?;
    let lease = super::lease(pool, run_id, "owner-a").await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, shard, execution, firing, attempt, queue, machine, repeat, body)
         VALUES ($1, $2, 0, 47, 0, 'cpu', 'machine-a', 'safe', $3)",
    )
    .bind(run_id)
    .bind(lease.shard)
    .bind(super::pack(r#"{"work":true}"#))
    .execute(pool)
    .await?;
    let claim = steps::claim(pool, "cpu", "machine-a", "remote-worker", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("claim missing".into()))?;
    sqlx::query(
        "UPDATE flow.step SET signal = 'cancel'
         WHERE run_id = $1 AND execution = 0 AND firing = 47 AND attempt = 0",
    )
    .bind(run_id)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.timer (run_id, shard, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, 0, 47, 0, 'cancel_grace', clock_timestamp() - interval '1 second')",
    )
    .bind(run_id)
    .bind(lease.shard)
    .execute(pool)
    .await?;
    assert!(!steps::acknowledge_cancel(pool, &claim).await?);
    assert_eq!(timers::due(pool, &shard_lease(&lease), 10).await?.len(), 1);
    assert!(
        turn::save(
            pool,
            &lease,
            &Save {
                records: vec![Record {
                    origin: "engine".into(),
                    body: r#"{"kind":"cancel_grace","firing":47}"#.into()
                }],
                fired: vec![(47, 0, "cancel_grace".into())],
                ..Save::default()
            }
        )
        .await?
    );
    assert!(
        timers::due(pool, &shard_lease(&lease), 10)
            .await?
            .is_empty()
    );
    let terminal_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(terminal_count, 1);
    Ok(())
}

async fn paired_timeout_consumes_cancel_grace(pool: &PgPool, key: &str) -> Result<(), sqlx::Error> {
    let (lease, _claim) = setup(pool, key, 46).await?;
    sqlx::query(
        "INSERT INTO flow.timer (run_id, shard, execution, firing, attempt, kind, due_at)
         VALUES ($1, $2, 0, 46, 0, 'cancel_grace', clock_timestamp() + interval '1 hour')",
    )
    .bind(lease.run_id)
    .bind(lease.shard)
    .execute(pool)
    .await?;
    assert!(settle(pool, &lease, 46).await?);
    assert!(
        timers::due(pool, &shard_lease(&lease), 10)
            .await?
            .is_empty()
    );
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.timer WHERE run_id = $1 AND execution = 0 AND firing = 46 AND attempt = 0",
    )
    .bind(lease.run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(remaining, 0);
    Ok(())
}

async fn assert_race(pool: &PgPool, key: &str) -> Result<(), sqlx::Error> {
    let (lease, claim) = setup(pool, key, 41).await?;
    let timers = timers::due(pool, &shard_lease(&lease), 10).await?;
    assert_eq!(timers.len(), 1);
    assert_eq!(timers[0].0.run_id, lease.run_id);
    assert_eq!(timers[0].1, "timeout");
    let (timeout, late) = tokio::join!(
        settle(pool, &lease, 41),
        steps::complete(pool, &claim, r#"{"late":true}"#),
    );
    assert!(timeout?);
    assert!(!late?);
    assert!(!settle(pool, &lease, 41).await?);
    assert!(
        timers::due(pool, &shard_lease(&lease), 10)
            .await?
            .is_empty()
    );
    let encoded: Vec<u8> = sqlx::query_scalar("SELECT body FROM flow.record WHERE run_id = $1")
        .bind(lease.run_id)
        .fetch_one(pool)
        .await?;
    let records = scarlett_runtime::flow::store::codec::decode(&encoded)?;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].origin, "engine");
    assert_eq!(records[0].body, r#"{"kind":"timeout","firing":41}"#);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn due_timeout_and_expired_claim_settle_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    assert_race(&db.pool, "simultaneous").await?;
    remote_completion_with_pending_controls(&db.pool, "remote-controls").await?;
    cancel_grace_race(&db.pool, "cancel-grace-race").await?;
    paired_timeout_consumes_cancel_grace(&db.pool, "paired-controls").await
}

#[tokio::test]
#[ignore]
async fn local_due_timeout_rejects_completion() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (lease, key) = local_due_setup(&db.pool, "local-due").await?;
    assert_eq!(
        timers::due(&db.pool, &shard_lease(&lease), 10).await?.len(),
        1
    );
    let timeout = Save {
        records: vec![Record {
            origin: "engine".into(),
            body: r#"{"kind":"timeout","firing":44}"#.into(),
        }],
        fired: vec![(44, 0, "timeout".into())],
        ..Save::default()
    };
    assert!(turn::save(&db.pool, &lease, &timeout).await?);
    let local_claim = StepClaim {
        key,
        claim_no: 1,
        owner: "owner-local".into(),
        body: r#"{"work":true}"#.into(),
        repeat: Repeat::Safe,
        signal: None,
    };
    assert!(!steps::complete(&db.pool, &local_claim, r#"{"late":true}"#).await?);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn due_timeout_is_loaded_after_crash_and_settles_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (lease, claim) = setup(&db.pool, "crash-reload", 42).await?;
    let loaded = timers::due(&db.pool, &shard_lease(&lease), 10).await?;
    assert_eq!(loaded.len(), 1);
    assert!(settle(&db.pool, &lease, 42).await?);
    assert!(!steps::complete(&db.pool, &claim, r#"{"late":true}"#).await?);
    assert!(
        timers::due(&db.pool, &shard_lease(&lease), 10)
            .await?
            .is_empty()
    );
    Ok(())
}

#[tokio::test]
#[ignore]
async fn due_timeout_wins_expiry_sweep_for_never_repeat() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (lease, claim) = never_setup(&db.pool, "never-timeout-expiry", 48).await?;
    let (timeout, expired) =
        tokio::join!(settle(&db.pool, &lease, 48), expiry::sweep(&db.pool, 10));
    assert!(timeout?);
    assert_eq!(expired?, 0);
    assert!(!steps::complete(&db.pool, &claim, r#"{"late":true}"#).await?);
    let state: String =
        sqlx::query_scalar("SELECT state FROM flow.step WHERE run_id = $1 AND firing = 48")
            .bind(lease.run_id)
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(state, "dropped");
    let records: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
        .bind(lease.run_id)
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(records, 1);
    assert!(
        timers::due(&db.pool, &shard_lease(&lease), 10)
            .await?
            .is_empty()
    );
    Ok(())
}
