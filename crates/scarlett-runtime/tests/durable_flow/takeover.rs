use scarlett_runtime::flow::store::{
    expiry, inbox, runs, shard, steps, takeover, turn,
    types::{QueuedStep, Record, Repeat, Save, ShardLease, StepClaim, StepKey, Timer},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn run(pool: &PgPool, key: &str) -> Result<(Uuid, ShardLease), sqlx::Error> {
    let id = runs::start(
        pool,
        "takeover-tests",
        key,
        r#"{"nodes":[]}"#,
        1,
        "{}",
        None,
    )
    .await?;
    let shard_id: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    let lease = super::lease(pool, id, "owner-a").await?;
    Ok((
        id,
        ShardLease {
            shard: shard_id,
            lease_no: lease.lease_no,
            owner: lease.owner,
        },
    ))
}

async fn insert_local(
    pool: &PgPool,
    run: Uuid,
    shard: i16,
    firing: i64,
    repeat: Repeat,
    lease_no: i64,
    claim_no: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, local_lease, claim_no, claimed_by)
         VALUES ($1, 0, $2, 0, $3, 'takeover', '', $4, $5, 'running', $6, $7, 'owner-a')",
    )
    .bind(run)
    .bind(firing)
    .bind(shard)
    .bind(repeat.as_str())
    .bind(super::pack("{\"value\":true}"))
    .bind(lease_no)
    .bind(claim_no)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_remote(
    pool: &PgPool,
    run: Uuid,
    shard: i16,
    firing: i64,
    repeat: Repeat,
    claim_no: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, claim_no, claimed_by, claim_until)
         VALUES ($1, 0, $2, 0, $3, 'takeover', 'remote', $4, $5, 'running', $6, 'remote-a', clock_timestamp() - interval '1 second')",
    )
    .bind(run)
    .bind(firing)
    .bind(shard)
    .bind(repeat.as_str())
    .bind(super::pack("{\"value\":true}"))
    .bind(claim_no)
    .execute(pool)
    .await?;
    Ok(())
}

async fn state(
    pool: &PgPool,
    run: Uuid,
    firing: i64,
) -> Result<(String, i64, Option<i64>), sqlx::Error> {
    sqlx::query(
        "SELECT state, claim_no, local_lease FROM flow.step WHERE run_id = $1 AND firing = $2",
    )
    .bind(run)
    .bind(firing)
    .fetch_one(pool)
    .await
    .map(|row| {
        (
            row.get("state"),
            row.get("claim_no"),
            row.get("local_lease"),
        )
    })
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_recovers_all_repeat_policies_and_rejects_stale_completion()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, old) = run(pool, "all-policies").await?;
    insert_local(pool, run_id, old.shard, 1, Repeat::Safe, old.lease_no, 1).await?;
    insert_local(
        pool,
        run_id,
        old.shard,
        2,
        Repeat::CheckFirst,
        old.lease_no,
        1,
    )
    .await?;
    insert_local(pool, run_id, old.shard, 3, Repeat::Never, old.lease_no, 1).await?;
    super::expire(pool, old.shard).await?;
    let current = super::lease(pool, run_id, "owner-b").await?;
    assert_eq!(
        takeover::recover(
            pool,
            &ShardLease {
                shard: current.shard,
                lease_no: current.lease_no,
                owner: current.owner.clone()
            },
            16
        )
        .await?,
        3
    );
    assert_eq!(state(pool, run_id, 1).await?, ("queued".into(), 1, None));
    assert_eq!(state(pool, run_id, 2).await?, ("queued".into(), 1, None));
    assert_eq!(state(pool, run_id, 3).await?.0, "done");
    let reclaimed = steps::claim(pool, "takeover", "worker-b", "worker-b", 30_000)
        .await?
        .expect("reclaimed step");
    assert_eq!(reclaimed.key.firing, 1);
    assert_eq!(reclaimed.claim_no, 2);
    let old_claim = StepClaim {
        key: StepKey {
            run_id,
            execution: 0,
            firing: 1,
            attempt: 0,
        },
        claim_no: 1,
        owner: "owner-a".into(),
        body: "{\"value\":true}".into(),
        signal: None,
        repeat: Repeat::Safe,
    };
    assert!(!steps::complete(pool, &old_claim, "{\"late\":true}").await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_stops_at_five_tries_and_leaves_remote_expiry_to_sweeper()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, old) = run(pool, "five-tries").await?;
    insert_local(pool, run_id, old.shard, 1, Repeat::Safe, old.lease_no, 4).await?;
    insert_local(
        pool,
        run_id,
        old.shard,
        2,
        Repeat::CheckFirst,
        old.lease_no,
        4,
    )
    .await?;
    insert_local(pool, run_id, old.shard, 3, Repeat::Never, old.lease_no, 5).await?;
    insert_remote(pool, run_id, old.shard, 4, Repeat::Safe, 4).await?;
    insert_remote(pool, run_id, old.shard, 5, Repeat::CheckFirst, 4).await?;
    insert_remote(pool, run_id, old.shard, 6, Repeat::Never, 4).await?;
    super::expire(pool, old.shard).await?;
    let current = super::lease(pool, run_id, "owner-b").await?;
    let current = ShardLease {
        shard: current.shard,
        lease_no: current.lease_no,
        owner: current.owner,
    };
    assert_eq!(takeover::recover(pool, &current, 16).await?, 3);
    assert_eq!(state(pool, run_id, 1).await?.0, "queued");
    assert_eq!(state(pool, run_id, 2).await?.0, "queued");
    assert_eq!(state(pool, run_id, 3).await?.0, "done");
    assert_eq!(state(pool, run_id, 4).await?.0, "running");
    assert_eq!(expiry::sweep(pool, 16).await?, 3);
    assert_eq!(state(pool, run_id, 4).await?.0, "queued");
    assert_eq!(state(pool, run_id, 5).await?.0, "queued");
    assert_eq!(state(pool, run_id, 6).await?.0, "done");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_check_first_crosses_remote_fifth_claim_without_duplicate_effects()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, old) = run(pool, "check-first-handoff").await?;
    insert_local(
        pool,
        run_id,
        old.shard,
        7,
        Repeat::CheckFirst,
        old.lease_no,
        3,
    )
    .await?;
    super::expire(pool, old.shard).await?;
    let current = super::lease(pool, run_id, "owner-b").await?;
    let current = ShardLease {
        shard: current.shard,
        lease_no: current.lease_no,
        owner: current.owner,
    };
    assert_eq!(takeover::recover(pool, &current, 8).await?, 1);
    let fourth = steps::claim(pool, "takeover", "remote-b", "remote-b", 30_000)
        .await?
        .expect("fourth claim");
    assert_eq!(fourth.claim_no, 4);
    sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second' WHERE run_id = $1 AND firing = 7").bind(run_id).execute(pool).await?;
    assert_eq!(expiry::sweep(pool, 8).await?, 1);
    let fifth = steps::claim(pool, "takeover", "remote-c", "remote-c", 30_000)
        .await?
        .expect("fifth claim");
    assert_eq!(fifth.claim_no, 5);
    assert!(!steps::complete(pool, &fourth, "{\"late\":true}").await?);
    sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second' WHERE run_id = $1 AND firing = 7 AND claim_no = 5").bind(run_id).execute(pool).await?;
    assert_eq!(expiry::sweep(pool, 8).await?, 1);
    assert_eq!(state(pool, run_id, 7).await?.0, "done");
    assert_eq!(
        steps::claim(pool, "takeover", "remote-d", "remote-d", 30_000).await?,
        None
    );
    let inbox_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:7:0'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(inbox_count, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_check_first_local_loss_requeues_and_fences_delayed_completion()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, old) = run(pool, "check-first-local-loss").await?;
    insert_local(
        pool,
        run_id,
        old.shard,
        11,
        Repeat::CheckFirst,
        old.lease_no,
        1,
    )
    .await?;
    super::expire(pool, old.shard).await?;
    let lease_b = super::lease(pool, run_id, "owner-b").await?;
    let shard_b = ShardLease {
        shard: lease_b.shard,
        lease_no: lease_b.lease_no,
        owner: lease_b.owner,
    };
    assert_eq!(takeover::recover(pool, &shard_b, 8).await?, 1);
    assert_eq!(state(pool, run_id, 11).await?, ("queued".into(), 1, None));
    let claim_b = steps::claim(pool, "takeover", "worker-b", "worker-b", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing reclaimed claim".into()))?;
    assert_eq!(claim_b.claim_no, 2);
    assert_eq!(claim_b.repeat, Repeat::CheckFirst);
    let stale_a = StepClaim {
        key: claim_b.key,
        claim_no: 1,
        owner: "owner-a".into(),
        body: claim_b.body.clone(),
        signal: None,
        repeat: Repeat::CheckFirst,
    };
    assert!(!steps::complete(pool, &stale_a, "{\"winner\":\"a\"}").await?);
    assert!(steps::complete(pool, &claim_b, "{\"winner\":\"b\"}").await?);
    let inbox_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:11:0'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(inbox_count, 1);
    let body: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:11:0'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(super::unpack(&body), "{\"winner\":\"b\"}");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn repeated_takeover_rejects_stale_local_completions() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, old) = run(pool, "repeated-local-handoff").await?;
    insert_local(pool, run_id, old.shard, 8, Repeat::Safe, old.lease_no, 1).await?;
    super::expire(pool, old.shard).await?;
    let lease_b = super::lease(pool, run_id, "owner-b").await?;
    let shard_b = ShardLease {
        shard: lease_b.shard,
        lease_no: lease_b.lease_no,
        owner: lease_b.owner,
    };
    assert_eq!(takeover::recover(pool, &shard_b, 8).await?, 1);
    let claim_b = steps::claim(pool, "takeover", "owner-b", "owner-b", 30_000)
        .await?
        .expect("B claim");
    assert_eq!(claim_b.claim_no, 2);
    sqlx::query("UPDATE flow.step SET local_lease = $2, claim_until = NULL, claimed_by = 'owner-b', state = 'running' WHERE run_id = $1 AND firing = 8")
        .bind(run_id)
        .bind(shard_b.lease_no)
        .execute(pool)
        .await?;
    super::expire(pool, shard_b.shard).await?;
    let lease_c = super::lease(pool, run_id, "owner-c").await?;
    let shard_c = ShardLease {
        shard: lease_c.shard,
        lease_no: lease_c.lease_no,
        owner: lease_c.owner,
    };
    assert_eq!(takeover::recover(pool, &shard_c, 8).await?, 1);
    let claim_c = steps::claim(pool, "takeover", "owner-c", "owner-c", 30_000)
        .await?
        .expect("C claim");
    assert_eq!(claim_c.claim_no, 3);
    let stale_a = StepClaim {
        key: claim_c.key,
        claim_no: 1,
        owner: "owner-a".into(),
        body: claim_c.body.clone(),
        signal: None,
        repeat: Repeat::Safe,
    };
    let stale_b = StepClaim {
        key: claim_c.key,
        claim_no: 2,
        owner: "owner-b".into(),
        body: claim_c.body.clone(),
        signal: None,
        repeat: Repeat::Safe,
    };
    assert!(!steps::complete(pool, &stale_a, "{\"stale\":\"a\"}").await?);
    assert!(!steps::complete(pool, &stale_b, "{\"stale\":\"b\"}").await?);
    assert!(steps::complete(pool, &claim_c, "{\"final\":true}").await?);
    let inbox_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:8:0'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(inbox_count, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_never_loss_clears_timers_and_safe_loss_preserves_deadline()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, old) = run(pool, "timer-loss").await?;
    insert_local(pool, run_id, old.shard, 9, Repeat::Never, old.lease_no, 1).await?;
    insert_local(pool, run_id, old.shard, 10, Repeat::Safe, old.lease_no, 1).await?;
    sqlx::query("INSERT INTO flow.timer (run_id, execution, firing, attempt, kind, shard, due_at) VALUES ($1, 0, 9, 0, 'timeout', $2, clock_timestamp() + interval '1 hour'), ($1, 0, 9, 0, 'cancel_grace', $2, clock_timestamp() + interval '2 hours'), ($1, 0, 10, 0, 'retry', $2, clock_timestamp() + interval '3 hours')").bind(run_id).bind(old.shard).execute(pool).await?;
    let safe_deadline: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT due_at FROM flow.timer WHERE run_id = $1 AND firing = 10 AND kind = 'retry'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    super::expire(pool, old.shard).await?;
    let current = super::lease(pool, run_id, "owner-b").await?;
    let current = ShardLease {
        shard: current.shard,
        lease_no: current.lease_no,
        owner: current.owner,
    };
    assert_eq!(takeover::recover(pool, &current, 16).await?, 2);
    let never_timers: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id = $1 AND firing = 9")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(never_timers, 0);
    assert_eq!(state(pool, run_id, 9).await?.0, "done");
    assert_eq!(state(pool, run_id, 10).await?, ("queued".into(), 1, None));
    let retained: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT due_at FROM flow.timer WHERE run_id = $1 AND firing = 10 AND kind = 'retry'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(retained, safe_deadline);
    let result_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:9:0'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(result_count, 1);
    Ok(())
}
#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_deadline_dominance_preserves_due_claims_and_fences_never()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run_id, old) = run(pool, "deadline-dominance").await?;
    insert_local(pool, run_id, old.shard, 20, Repeat::Safe, old.lease_no, 7).await?;
    insert_local(
        pool,
        run_id,
        old.shard,
        21,
        Repeat::CheckFirst,
        old.lease_no,
        8,
    )
    .await?;
    insert_local(pool, run_id, old.shard, 22, Repeat::Never, old.lease_no, 1).await?;
    sqlx::query("INSERT INTO flow.timer (run_id, execution, firing, attempt, kind, shard, due_at) VALUES ($1, 0, 20, 0, 'timeout', $2, TIMESTAMPTZ '2000-01-01 00:00:00+00'), ($1, 0, 21, 0, 'cancel_grace', $2, TIMESTAMPTZ '2000-01-02 00:00:00+00'), ($1, 0, 22, 0, 'timeout', $2, TIMESTAMPTZ '2999-01-01 00:00:00+00')").bind(run_id).bind(old.shard).execute(pool).await?;
    super::expire(pool, old.shard).await?;
    let current = super::lease(pool, run_id, "owner-b").await?;
    let current = ShardLease {
        shard: current.shard,
        lease_no: current.lease_no,
        owner: current.owner,
    };
    assert_eq!(takeover::recover(pool, &current, 16).await?, 1);
    assert_eq!(
        state(pool, run_id, 20).await?,
        ("running".into(), 7, Some(old.lease_no))
    );
    assert_eq!(
        state(pool, run_id, 21).await?,
        ("running".into(), 8, Some(old.lease_no))
    );
    assert_eq!(state(pool, run_id, 22).await?, ("done".into(), 1, None));
    let due_kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM flow.timer WHERE run_id = $1 AND firing IN (20, 21) ORDER BY firing",
    )
    .bind(run_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(due_kinds, vec!["timeout", "cancel_grace"]);
    let future_timers: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id = $1 AND firing = 22")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(future_timers, 0);
    let due_results: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key IN ('step:0:20:0', 'step:0:21:0')").bind(run_id).fetch_one(pool).await?;
    assert_eq!(due_results, 0);
    let result_body: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:22:0'",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    let result_body =
        result_body.ok_or_else(|| sqlx::Error::Protocol("missing uncertain result".into()))?;
    assert!(super::unpack(&result_body).contains("uncertain"));
    let stale = StepClaim {
        key: StepKey {
            run_id,
            execution: 0,
            firing: 22,
            attempt: 0,
        },
        claim_no: 1,
        owner: "owner-a".into(),
        body: "{\"value\":true}".into(),
        signal: None,
        repeat: Repeat::Never,
    };
    assert!(!steps::complete(pool, &stale, "{\"late\":true}").await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn dedicated_claim_rolls_back_on_lost_result_collision_and_retries_once()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let graph = r#"{"nodes":[]}"#;
    let id = runs::start_versioned(
        pool,
        "takeover-tests",
        "dedicated-claim",
        graph,
        &super::pack(graph),
        1,
        "{}",
        None,
    )
    .await?;
    let old = super::lease(pool, id, "owner-a").await?;
    assert!(old.shard >= 64);
    let save = Save {
        applied: vec![inbox::pending(pool, &old).await?[0].id],
        records: vec![Record {
            origin: "engine".into(),
            body: r#"{"dispatched":true}"#.into(),
        }],
        steps: [(1, Repeat::CheckFirst), (2, Repeat::Never)]
            .into_iter()
            .map(|(firing, repeat)| QueuedStep {
                firing,
                attempt: 0,
                queue: "takeover".into(),
                machine: String::new(),
                repeat,
                body: "{}".into(),
            })
            .collect(),
        local: vec![(1, 0), (2, 0)],
        timers: vec![Timer {
            firing: 2,
            attempt: 0,
            kind: "timeout".into(),
            delay_ms: 3_600_000,
        }],
        ..Save::default()
    };
    assert!(turn::save(pool, &old, &save).await?);
    sqlx::query(
        "INSERT INTO flow.inbox (run_id, shard, dedupe_key, body)
         VALUES ($1, $2, 'step:0:2:0', $3)",
    )
    .bind(id)
    .bind(old.shard)
    .bind(super::pack(r#"{"conflict":true}"#))
    .execute(pool)
    .await?;
    super::expire(pool, old.shard).await?;
    assert!(matches!(
        shard::claim(pool, old.shard, "owner-b", &[1], 30_000).await,
        Err(sqlx::Error::Protocol(_))
    ));
    for firing in [1, 2] {
        assert_eq!(
            state(pool, id, firing).await?,
            ("running".into(), 0, Some(old.lease_no))
        );
    }
    let timers: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id = $1")
        .bind(id)
        .fetch_one(pool)
        .await?;
    assert_eq!(timers, 1);
    let conflict: Vec<u8> = sqlx::query_scalar(
        "DELETE FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:2:0' RETURNING body",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    assert_eq!(super::unpack(&conflict), r#"{"conflict":true}"#);

    let fresh = shard::claim(pool, old.shard, "owner-b", &[1], 30_000)
        .await?
        .expect("claim after rollback");
    assert_eq!(fresh.lease_no, old.lease_no + 1);
    assert_eq!(state(pool, id, 1).await?, ("queued".into(), 0, None));
    assert_eq!(state(pool, id, 2).await?, ("done".into(), 0, None));
    assert_eq!(takeover::recover(pool, &fresh, 10).await?, 0);
    let results: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'step:%'",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        results,
        vec![super::pack(
            r#"{"class":"uncertain","execution":0,"firing":2,"attempt":0}"#
        )]
    );
    for claim_no in 1..=5 {
        let claim = steps::claim(pool, "takeover", "worker", "worker", 30_000)
            .await?
            .expect("lost local work offered to worker");
        assert_eq!(claim.claim_no, claim_no);
        assert_eq!(claim.repeat, Repeat::CheckFirst);
        sqlx::query(
            "UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second'
             WHERE run_id = $1 AND firing = 1",
        )
        .bind(id)
        .execute(pool)
        .await?;
        assert_eq!(expiry::sweep(pool, 1).await?, 1);
        assert!(!steps::complete(pool, &claim, "{}").await?);
    }
    assert_eq!(state(pool, id, 1).await?, ("done".into(), 5, None));
    assert_eq!(expiry::sweep(pool, 1).await?, 0);
    let lost: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:1:0'",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        lost,
        vec![super::pack(
            r#"{"class":"worker_lost","execution":0,"firing":1,"attempt":0}"#
        )]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_owners_and_existing_results_cannot_requeue_running_steps()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (id, old) = run(pool, "stale-requeue").await?;
    insert_local(pool, id, old.shard, 1, Repeat::Safe, old.lease_no, 1).await?;
    assert_eq!(takeover::recover(pool, &old, 1).await?, 0);
    super::expire(pool, old.shard).await?;
    let fresh = shard::claim(pool, old.shard, "owner-b", &[1], 30_000)
        .await?
        .expect("successor lease");
    insert_local(pool, id, old.shard, 2, Repeat::Safe, fresh.lease_no, 1).await?;
    assert_eq!(takeover::recover(pool, &old, 2).await?, 0);
    assert_eq!(takeover::recover(pool, &fresh, 2).await?, 1);
    assert_eq!(
        state(pool, id, 2).await?,
        ("running".into(), 1, Some(fresh.lease_no))
    );
    insert_remote(pool, id, old.shard, 3, Repeat::Safe, 2).await?;
    sqlx::query(
        "INSERT INTO flow.inbox (run_id, shard, dedupe_key, body)
         VALUES ($1, $2, 'step:0:3:0', $3)",
    )
    .bind(id)
    .bind(old.shard)
    .bind(super::pack("{}"))
    .execute(pool)
    .await?;
    assert!(matches!(
        expiry::sweep(pool, 1).await,
        Err(sqlx::Error::Protocol(_))
    ));
    assert_eq!(state(pool, id, 3).await?, ("running".into(), 2, None));
    Ok(())
}
