use scarlett_runtime::flow::store::{
    codec, expiry, group, inbox, runs, schema, shard, takeover, timers, turn,
    types::{QueuedStep, Record, Repeat, Save, ShardLease, Timer},
};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

async fn start(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, "owner-handoff", key, "{}", 1, "{}", None).await
}

async fn hold_shard_share(
    pool: &PgPool,
    shard_id: i16,
) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT shard FROM flow.shard WHERE shard = $1 FOR SHARE")
        .bind(shard_id)
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

fn advertised_save(message: i64, reserve: i64) -> Save {
    Save {
        applied: vec![message],
        records: vec![Record {
            origin: "engine".into(),
            body: "{\"advertised\":true}".into(),
        }],
        steps: vec![
            QueuedStep {
                firing: 1,
                attempt: 0,
                queue: "owner-handoff".into(),
                body: "{\"kind\":\"safe\"}".into(),
                machine: "machine-a".into(),
                repeat: Repeat::Safe,
            },
            QueuedStep {
                firing: 2,
                attempt: 0,
                queue: "owner-handoff".into(),
                body: "{\"kind\":\"check-first\"}".into(),
                machine: "machine-a".into(),
                repeat: Repeat::CheckFirst,
            },
            QueuedStep {
                firing: 3,
                attempt: 0,
                queue: "owner-handoff".into(),
                body: "{\"kind\":\"never\"}".into(),
                machine: "machine-a".into(),
                repeat: Repeat::Never,
            },
        ],
        local: vec![(1, 0), (2, 0), (3, 0)],
        reserve,
        ..Save::default()
    }
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn advertised_local_commit_survives_owner_change_without_stale_effects_or_double_reserve()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    sqlx::query(
        "INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ('owner-handoff', 5, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling",
    )
    .execute(pool)
    .await?;
    let run = start(pool, "advertised-local").await?;
    let old = super::lease(pool, run, "owner-a").await?;
    let start_message = inbox::pending(pool, &old)
        .await?
        .first()
        .map(|message| message.id)
        .ok_or_else(|| sqlx::Error::Protocol("missing start inbox message".into()))?;
    let save = advertised_save(start_message, 5);
    let committed = group::commit(pool, &[(&old, &save)]).await?;
    assert_eq!(committed.saved, vec![run]);

    super::expire(pool, old.shard).await?;
    let fresh = super::lease(pool, run, "owner-b").await?;
    let stale = group::commit(pool, &[(&old, &save)]).await?;
    assert_eq!(stale.stale, vec![run]);
    assert!(stale.saved.is_empty());

    let replacement = ShardLease {
        shard: fresh.shard,
        lease_no: fresh.lease_no,
        owner: fresh.owner,
    };
    let states: Vec<(i64, String, i64, Option<i64>)> = sqlx::query_as(
        "SELECT firing, state, claim_no, local_lease FROM flow.step WHERE run_id = $1 ORDER BY firing",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        states,
        vec![
            (1, "queued".into(), 0, None),
            (2, "queued".into(), 0, None),
            (3, "done".into(), 0, None)
        ]
    );
    assert_eq!(takeover::recover(pool, &replacement, 16).await?, 0);
    let effects: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT dedupe_key, body FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].0, "step:0:3:0");
    assert_eq!(
        super::unpack(&effects[0].1),
        "{\"class\":\"uncertain\",\"execution\":0,\"firing\":3,\"attempt\":0}"
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT reserved FROM flow.budget WHERE project_id = 'owner-handoff'",
        )
        .fetch_one(pool)
        .await?,
        5
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn owner_absent_timed_wait_is_due_once_and_replacement_fires_database_row()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = start(pool, "timed-wait-handoff").await?;
    let old = super::lease(pool, run, "owner-a").await?;
    let start_message = inbox::pending(pool, &old)
        .await?
        .first()
        .map(|message| message.id)
        .ok_or_else(|| sqlx::Error::Protocol("missing start inbox message".into()))?;
    let save = Save {
        applied: vec![start_message],
        records: vec![Record {
            origin: "engine".into(),
            body: "{\"wait\":true}".into(),
        }],
        steps: vec![QueuedStep {
            firing: 9,
            attempt: 0,
            queue: "wait".into(),
            body: "{\"wait\":true}".into(),
            machine: "machine-a".into(),
            repeat: Repeat::CheckFirst,
        }],
        timers: vec![Timer {
            firing: 9,
            attempt: 0,
            kind: "timeout".into(),
            delay_ms: 0,
        }],
        ..Save::default()
    };
    assert!(turn::save(pool, &old, &save).await?);
    super::expire(pool, old.shard).await?;
    let fresh = super::lease(pool, run, "owner-b").await?;
    let replacement = ShardLease {
        shard: fresh.shard,
        lease_no: fresh.lease_no,
        owner: fresh.owner.to_owned(),
    };
    let due = timers::due(pool, &replacement, 10).await?;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].0.firing, 9);
    assert_eq!(due[0].1, "timeout");
    let due_again = timers::due(pool, &replacement, 10).await?;
    assert_eq!(due_again.len(), 1);
    assert_eq!(due_again[0].0, due[0].0);
    assert_eq!(due_again[0].1, due[0].1);

    let fired = Save {
        records: vec![Record {
            origin: "engine".into(),
            body: "{\"timeout\":9}".into(),
        }],
        fired: vec![(9, 0, "timeout".into())],
        ..Save::default()
    };
    assert!(turn::save(pool, &fresh, &fired).await?);
    assert!(timers::due(pool, &replacement, 10).await?.is_empty());
    assert_eq!(expiry::sweep(pool, 10).await?, 0);
    let frame: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.record WHERE run_id = $1 AND execution = 0 AND first_seq = 1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(codec::decode(&frame)?, fired.records);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn active_writer_share_lock_blocks_takeover_until_release() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run = start(pool, "share-lock").await?;
    let old = super::lease(pool, run, "owner-a").await?;
    super::expire(pool, old.shard).await?;
    let holder = hold_shard_share(pool, old.shard).await?;
    assert!(
        shard::claim(pool, old.shard, "owner-b", &[1], 30_000)
            .await?
            .is_none()
    );
    holder.rollback().await?;
    let fresh = shard::claim(pool, old.shard, "owner-b", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("takeover did not acquire shard".into()))?;
    assert_eq!(fresh.shard, old.shard);
    assert_eq!(fresh.lease_no, old.lease_no + 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn failed_writer_ack_is_stale_and_fresh_owner_recovers_late_completion()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    schema::install(pool).await?;
    let run = start(pool, "late-completion").await?;
    let old = super::lease(pool, run, "owner-a").await?;
    super::expire(pool, old.shard).await?;
    let owner_b = shard::claim(pool, old.shard, "owner-b", &[1], 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("fresh owner missing".into()))?;
    let fresh = runs::view(pool, &owner_b, run)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("fresh run missing".into()))?;
    assert_eq!(fresh.lease_no, old.lease_no + 1);
    let stale_save = Save {
        records: vec![scarlett_runtime::flow::store::types::Record {
            origin: "host".into(),
            body: "{\"stale\":true}".into(),
        }],
        ..Save::default()
    };
    assert!(!turn::save(pool, &old, &stale_save).await?);
    let first_save = Save {
        records: vec![scarlett_runtime::flow::store::types::Record {
            origin: "host".into(),
            body: "{\"recovered\":true}".into(),
        }],
        ..Save::default()
    };
    assert!(turn::save(pool, &fresh, &first_save).await?);
    let fresh = runs::view(pool, &owner_b, run)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("fresh run missing after save".into()))?;
    assert_eq!(fresh.next_seq, 1);
    assert!(!turn::save(pool, &old, &stale_save).await?);
    let current = runs::view(pool, &owner_b, run).await?;
    assert!(current.is_some());
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_recovers_bounded_stale_local_batch_exactly_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let run = start(pool, "bounded-batch").await?;
    let old = super::lease(pool, run, "owner-a").await?;
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, local_lease)
         SELECT $1, 0, n, 0, $2, 'owner-handoff', '',
                CASE n % 3 WHEN 1 THEN 'safe' WHEN 2 THEN 'check_first' ELSE 'never' END,
                $4, 'running', $3 FROM generate_series(1, 513) AS g(n)",
    )
    .bind(run)
    .bind(old.shard)
    .bind(old.lease_no)
    .bind(super::pack("{}"))
    .execute(pool)
    .await?;
    super::expire(pool, old.shard).await?;
    let current = super::lease(pool, run, "owner-b").await?;
    let current = ShardLease {
        shard: current.shard,
        lease_no: current.lease_no,
        owner: current.owner,
    };
    let states: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT repeat, state, count(*) FROM flow.step
         WHERE run_id = $1 AND claim_no = 0 AND local_lease IS NULL
         GROUP BY repeat, state ORDER BY repeat, state",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        states,
        vec![
            ("check_first".into(), "queued".into(), 171),
            ("never".into(), "done".into(), 171),
            ("safe".into(), "queued".into(), 171)
        ]
    );
    assert_eq!(takeover::recover(pool, &current, 512).await?, 0);
    let uncertain_rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT dedupe_key, body FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'step:%'",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(uncertain_rows.len(), 171);
    for (key, body) in uncertain_rows {
        let receipt: serde_json::Value = serde_json::from_str(&super::unpack(&body))
            .map_err(|e| sqlx::Error::Decode(e.into()))?;
        let firing = receipt["firing"].as_i64().expect("firing");
        assert_eq!(firing % 3, 0);
        assert_eq!(receipt["class"], "uncertain");
        assert_eq!(key, format!("step:0:{firing}:0"));
    }
    Ok(())
}
