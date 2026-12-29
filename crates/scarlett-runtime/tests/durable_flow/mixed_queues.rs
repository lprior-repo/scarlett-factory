use scarlett_runtime::flow::store::{
    runs, steps, takeover, turn,
    types::{QueuedStep, Record, Repeat, Save, ShardLease},
};
use sqlx::Row;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn one_save_keeps_wait_and_local_rows_out_of_remote_claims() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = runs::start(
        pool,
        "mixed-queues",
        "same-save",
        r#"{"nodes":[]}"#,
        1,
        "{}",
        None,
    )
    .await?;
    let lease = super::lease(pool, run_id, "mixed-queue-owner").await?;
    let steps = vec![
        QueuedStep {
            firing: 1,
            attempt: 0,
            queue: "wait".to_owned(),
            body: "{\"key\":\"wait-safe\"}".to_owned(),
            machine: "machine-a".to_owned(),
            repeat: Repeat::Safe,
        },
        QueuedStep {
            firing: 2,
            attempt: 0,
            queue: "wait".to_owned(),
            body: "{\"key\":\"wait-check\"}".to_owned(),
            machine: "machine-a".to_owned(),
            repeat: Repeat::CheckFirst,
        },
        QueuedStep {
            firing: 3,
            attempt: 0,
            queue: "local_lease".to_owned(),
            body: "{\"key\":\"local-safe\"}".to_owned(),
            machine: "machine-a".to_owned(),
            repeat: Repeat::Safe,
        },
        QueuedStep {
            firing: 4,
            attempt: 0,
            queue: "local_lease".to_owned(),
            body: "{\"key\":\"local-check\"}".to_owned(),
            machine: "machine-a".to_owned(),
            repeat: Repeat::CheckFirst,
        },
        QueuedStep {
            firing: 5,
            attempt: 0,
            queue: "remote".to_owned(),
            body: "{\"key\":\"remote-safe\"}".to_owned(),
            machine: "machine-a".to_owned(),
            repeat: Repeat::Safe,
        },
        QueuedStep {
            firing: 6,
            attempt: 0,
            queue: "remote".to_owned(),
            body: "{\"key\":\"remote-check\"}".to_owned(),
            machine: "machine-a".to_owned(),
            repeat: Repeat::CheckFirst,
        },
        QueuedStep {
            firing: 7,
            attempt: 0,
            queue: "cpu".to_owned(),
            body: "{\"key\":\"cpu\"}".to_owned(),
            machine: "machine-a".to_owned(),
            repeat: Repeat::Safe,
        },
    ];
    let save = Save {
        records: vec![Record {
            origin: "engine".to_owned(),
            body: r#"{"event":"mixed_queues"}"#.to_owned(),
        }],
        steps,
        local: vec![(3, 0), (4, 0)],
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await?);
    let refreshed = super::lease(pool, run_id, "mixed-queue-owner").await?;
    assert_eq!(refreshed.next_seq, lease.next_seq + 1);

    let rows = sqlx::query(
        "SELECT firing, queue, state, claim_no, repeat FROM flow.step WHERE run_id = $1 ORDER BY firing",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(rows.len(), 7);
    for (index, row) in rows.iter().enumerate() {
        let firing: i64 = row.try_get("firing")?;
        assert_eq!(firing, (index + 1) as i64);
        let queue: String = row.try_get("queue")?;
        let state: String = row.try_get("state")?;
        let claim_no: i64 = row.try_get("claim_no")?;
        if firing <= 2 {
            assert_eq!(queue, "wait");
            assert_eq!(state, "queued");
            assert_eq!(claim_no, 0);
        } else if firing <= 4 {
            assert_eq!(queue, "local_lease");
            assert_eq!(state, "running");
            assert_eq!(claim_no, 1);
        } else if firing <= 6 {
            assert_eq!(queue, "remote");
            assert_eq!(state, "queued");
            assert_eq!(claim_no, 0);
        } else {
            assert_eq!(queue, "cpu");
            assert_eq!(state, "queued");
            assert_eq!(claim_no, 0);
        }
    }

    super::expire(pool, lease.shard).await?;
    let recovered = super::lease(pool, run_id, "recovery-owner").await?;
    let recovered_shard = ShardLease {
        shard: recovered.shard,
        lease_no: recovered.lease_no,
        owner: recovered.owner,
    };
    assert_eq!(takeover::recover(pool, &recovered_shard, 16).await?, 2);

    assert!(
        steps::claim(pool, "wait", "machine-a", "wait-worker", 60_000)
            .await?
            .is_none()
    );
    assert!(
        steps::claim(pool, "local_lease", "machine-b", "wrong-machine", 60_000)
            .await?
            .is_none()
    );
    let local_safe = steps::claim(pool, "local_lease", "machine-a", "local-worker", 60_000)
        .await?
        .ok_or_else(|| {
            sqlx::Error::Protocol("recovered safe local step was not claimable".into())
        })?;
    assert_eq!(local_safe.key.firing, 3);
    assert_eq!(local_safe.claim_no, 2);
    assert_eq!(local_safe.repeat, Repeat::Safe);
    let local_check = steps::claim(pool, "local_lease", "machine-a", "local-worker", 60_000)
        .await?
        .ok_or_else(|| {
            sqlx::Error::Protocol("recovered check-first local step was not claimable".into())
        })?;
    assert_eq!(local_check.key.firing, 4);
    assert_eq!(local_check.claim_no, 2);
    assert_eq!(local_check.repeat, Repeat::CheckFirst);
    assert!(
        steps::claim(pool, "local_lease", "machine-a", "local-worker", 60_000)
            .await?
            .is_none()
    );
    assert!(
        steps::claim(pool, "wait", "machine-a", "wait-worker", 60_000)
            .await?
            .is_none()
    );

    let first = steps::claim(pool, "remote", "machine-a", "remote-worker", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("safe remote step was not claimable".into()))?;
    assert_eq!(first.key.firing, 5);
    assert_eq!(first.repeat, Repeat::Safe);
    let second = steps::claim(pool, "remote", "machine-a", "remote-worker", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("check-first remote step was not claimable".into()))?;
    assert_eq!(second.key.firing, 6);
    assert_eq!(second.repeat, Repeat::CheckFirst);
    assert!(
        steps::claim(pool, "remote", "machine-a", "remote-worker", 60_000)
            .await?
            .is_none()
    );
    assert!(
        steps::claim(pool, "wait", "machine-a", "wait-worker", 60_000)
            .await?
            .is_none()
    );
    let cpu = steps::claim(pool, "cpu", "machine-a", "remote-worker", 60_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("ordinary cpu step was not claimable".into()))?;
    assert_eq!(cpu.key.firing, 7);
    assert_eq!(cpu.repeat, Repeat::Safe);
    assert!(
        steps::claim(pool, "local_lease", "machine-a", "local-worker", 60_000)
            .await?
            .is_none()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn local_takeover_then_four_remote_losses_and_never_uncertain() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run_id = scarlett_runtime::flow::store::runs::start(
        pool,
        "mixed-losses",
        "case",
        r#"{"nodes":[]}"#,
        1,
        "{}",
        None,
    )
    .await?;
    let lease = super::lease(pool, run_id, "owner-a").await?;
    let save = scarlett_runtime::flow::store::types::Save {
        steps: vec![
            scarlett_runtime::flow::store::types::QueuedStep {
                firing: 1,
                attempt: 0,
                queue: "local_lease".into(),
                body: "{}".into(),
                machine: "machine-a".into(),
                repeat: scarlett_runtime::flow::store::types::Repeat::Safe,
            },
            scarlett_runtime::flow::store::types::QueuedStep {
                firing: 2,
                attempt: 0,
                queue: "remote".into(),
                body: "{}".into(),
                machine: "".into(),
                repeat: scarlett_runtime::flow::store::types::Repeat::Never,
            },
        ],
        records: vec![scarlett_runtime::flow::store::types::Record {
            origin: "host".into(),
            body: "{}".into(),
        }],
        local: vec![(1, 0)],
        ..Default::default()
    };
    assert!(scarlett_runtime::flow::store::turn::save(pool, &lease, &save).await?);
    super::expire(pool, lease.shard).await?;
    let recovered = super::lease(pool, run_id, "takeover-owner").await?;
    let recovered_shard = scarlett_runtime::flow::store::types::ShardLease {
        shard: recovered.shard,
        lease_no: recovered.lease_no,
        owner: recovered.owner,
    };
    assert_eq!(
        scarlett_runtime::flow::store::takeover::recover(pool, &recovered_shard, 10).await?,
        1
    );
    let first = scarlett_runtime::flow::store::steps::claim(
        pool,
        "local_lease",
        "machine-a",
        "local",
        60_000,
    )
    .await?
    .ok_or_else(|| sqlx::Error::Protocol("missing local".into()))?;
    assert_eq!(first.claim_no, 2);
    for expected in 2..=5 {
        sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second' WHERE run_id = $1 AND firing = 1 AND claim_no = $2").bind(run_id).bind(expected).execute(pool).await?;
        assert_eq!(
            scarlett_runtime::flow::store::expiry::sweep(pool, 10).await?,
            1
        );
        if expected < 5 {
            let next = scarlett_runtime::flow::store::steps::claim(
                pool,
                "local_lease",
                "machine-a",
                "remote",
                60_000,
            )
            .await?
            .ok_or_else(|| sqlx::Error::Protocol("missing retry".into()))?;
            assert_eq!(next.claim_no, expected + 1);
        }
    }
    let never =
        scarlett_runtime::flow::store::steps::claim(pool, "remote", "machine-a", "never", 60_000)
            .await?
            .ok_or_else(|| sqlx::Error::Protocol("missing never".into()))?;
    assert_eq!(never.claim_no, 1);
    sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second' WHERE run_id = $1 AND firing = 2").bind(run_id).execute(pool).await?;
    assert_eq!(
        scarlett_runtime::flow::store::expiry::sweep(pool, 10).await?,
        1
    );
    assert!(
        scarlett_runtime::flow::store::steps::claim(
            pool,
            "local_lease",
            "machine-a",
            "sixth",
            60_000
        )
        .await?
        .is_none()
    );
    assert!(
        scarlett_runtime::flow::store::steps::claim(pool, "remote", "machine-a", "sixth", 60_000)
            .await?
            .is_none()
    );
    let rows = sqlx::query(
        "SELECT firing, state, claim_no FROM flow.step WHERE run_id = $1 ORDER BY firing",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].try_get::<String, _>("state")?, "done");
    assert_eq!(rows[0].try_get::<i64, _>("claim_no")?, 5);
    assert_eq!(rows[1].try_get::<String, _>("state")?, "done");
    let inbox = sqlx::query(
        "SELECT dedupe_key, body FROM flow.inbox WHERE run_id = $1 ORDER BY dedupe_key",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(inbox.len(), 3);
    assert_eq!(inbox[0].try_get::<String, _>("dedupe_key")?, "start");
    assert_eq!(inbox[1].try_get::<String, _>("dedupe_key")?, "step:0:1:0");
    assert!(super::unpack(&inbox[1].try_get::<Vec<u8>, _>("body")?).contains("worker_lost"));
    assert_eq!(inbox[2].try_get::<String, _>("dedupe_key")?, "step:0:2:0");
    assert!(super::unpack(&inbox[2].try_get::<Vec<u8>, _>("body")?).contains("uncertain"));
    Ok(())
}
