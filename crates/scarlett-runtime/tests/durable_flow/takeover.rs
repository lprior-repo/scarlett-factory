use scarlett_runtime::flow::store::{
    expiry, inbox, runs, shard, steps, takeover, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, ShardLease, StepKey, Timer},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn run(pool: &PgPool, key: &str) -> Result<Lease, sqlx::Error> {
    let id = crate::seed_run(
        pool,
        "takeover-tests",
        key,
        r#"{"nodes":[]}"#,
        1,
        "{}",
        None,
    )
    .await?;
    super::lease(pool, id, "owner-a").await
}

async fn replace(pool: &PgPool, old: &Lease, owner: &str) -> Result<Lease, sqlx::Error> {
    super::expire(pool, old.shard).await?;
    let current = super::lease(pool, old.run_id, owner).await?;
    assert_eq!(current.lease_no, old.lease_no + 1);
    Ok(current)
}

async fn insert_local(
    pool: &PgPool,
    lease: &Lease,
    firing: i64,
    repeat: Repeat,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.step (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, local_lease)
         VALUES ($1, 0, $2, 0, $3, 'takeover', '', $4, $5, 'running', $6)",
    )
    .bind(lease.run_id)
    .bind(firing)
    .bind(lease.shard)
    .bind(repeat.as_str())
    .bind(super::pack("{\"value\":true}"))
    .bind(lease.lease_no)
    .execute(pool)
    .await?;
    Ok(())
}

async fn reject_local(pool: &PgPool, lease: &Lease, firing: i64) -> Result<(), sqlx::Error> {
    let key = StepKey {
        run_id: lease.run_id,
        execution: lease.execution,
        firing,
        attempt: 0,
    };
    let late = Save {
        records: vec![Record {
            origin: "engine".into(),
            body: r#"{"late":true}"#.into(),
        }],
        completed: vec![(key, 0)],
        ..Save::default()
    };
    assert!(!turn::save(pool, lease, &late).await?);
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
    let old = run(pool, "all-policies").await?;
    let run_id = old.run_id;
    insert_local(pool, &old, 1, Repeat::Safe).await?;
    insert_local(pool, &old, 2, Repeat::CheckFirst).await?;
    insert_local(pool, &old, 3, Repeat::Never).await?;
    replace(pool, &old, "owner-b").await?;
    assert_eq!(state(pool, run_id, 1).await?, ("queued".into(), 0, None));
    assert_eq!(state(pool, run_id, 2).await?, ("queued".into(), 0, None));
    assert_eq!(state(pool, run_id, 3).await?, ("done".into(), 0, None));
    let reclaimed = steps::claim(pool, "takeover", "worker-b", "worker-b", 30_000)
        .await?
        .expect("reclaimed step");
    assert_eq!(reclaimed.key.firing, 1);
    assert_eq!(reclaimed.claim_no, 1);
    reject_local(pool, &old, 1).await?;
    assert!(steps::complete(pool, &reclaimed, "{}").await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_leaves_remote_claims_and_retry_limit_to_sweeper() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let old = run(pool, "five-tries").await?;
    let run_id = old.run_id;
    insert_local(pool, &old, 1, Repeat::Safe).await?;
    insert_local(pool, &old, 2, Repeat::CheckFirst).await?;
    insert_local(pool, &old, 3, Repeat::Never).await?;
    insert_remote(pool, run_id, old.shard, 4, Repeat::Safe, 4).await?;
    insert_remote(pool, run_id, old.shard, 5, Repeat::CheckFirst, 4).await?;
    insert_remote(pool, run_id, old.shard, 6, Repeat::Never, 4).await?;
    insert_remote(pool, run_id, old.shard, 7, Repeat::Safe, 5).await?;
    replace(pool, &old, "owner-b").await?;
    assert_eq!(state(pool, run_id, 1).await?, ("queued".into(), 0, None));
    assert_eq!(state(pool, run_id, 2).await?, ("queued".into(), 0, None));
    assert_eq!(state(pool, run_id, 3).await?, ("done".into(), 0, None));
    for firing in 4..=6 {
        assert_eq!(
            state(pool, run_id, firing).await?,
            ("running".into(), 4, None)
        );
    }
    assert_eq!(state(pool, run_id, 7).await?, ("running".into(), 5, None));
    assert_eq!(expiry::sweep(pool, 2).await?, 2);
    assert_eq!(expiry::sweep(pool, 16).await?, 2);
    assert_eq!(expiry::sweep(pool, 16).await?, 0);
    assert_eq!(state(pool, run_id, 4).await?, ("queued".into(), 4, None));
    assert_eq!(state(pool, run_id, 5).await?, ("queued".into(), 4, None));
    assert_eq!(state(pool, run_id, 6).await?, ("done".into(), 4, None));
    assert_eq!(state(pool, run_id, 7).await?, ("done".into(), 5, None));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_check_first_crosses_remote_fifth_claim_without_duplicate_effects()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let old = run(pool, "check-first-handoff").await?;
    let run_id = old.run_id;
    insert_local(pool, &old, 7, Repeat::CheckFirst).await?;
    replace(pool, &old, "owner-b").await?;
    assert_eq!(state(pool, run_id, 7).await?, ("queued".into(), 0, None));
    for claim_no in 1..=3 {
        let claim = steps::claim(pool, "takeover", "remote-a", "remote-a", 30_000)
            .await?
            .expect("remote retry");
        assert_eq!(claim.claim_no, claim_no);
        sqlx::query(
            "UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second'
             WHERE run_id = $1 AND firing = 7",
        )
        .bind(run_id)
        .execute(pool)
        .await?;
        assert_eq!(expiry::sweep(pool, 8).await?, 1);
        assert!(!steps::complete(pool, &claim, "{}").await?);
    }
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
    let old = run(pool, "check-first-local-loss").await?;
    let run_id = old.run_id;
    insert_local(pool, &old, 11, Repeat::CheckFirst).await?;
    replace(pool, &old, "owner-b").await?;
    assert_eq!(state(pool, run_id, 11).await?, ("queued".into(), 0, None));
    let claim_b = steps::claim(pool, "takeover", "worker-b", "worker-b", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("missing reclaimed claim".into()))?;
    assert_eq!(claim_b.claim_no, 1);
    assert_eq!(claim_b.repeat, Repeat::CheckFirst);
    reject_local(pool, &old, 11).await?;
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
    let old = run(pool, "repeated-local-handoff").await?;
    let run_id = old.run_id;
    insert_local(pool, &old, 8, Repeat::Safe).await?;
    let lease_b = replace(pool, &old, "owner-b").await?;
    assert_eq!(state(pool, run_id, 8).await?, ("queued".into(), 0, None));
    let dispatched = sqlx::query(
        "UPDATE flow.step SET local_lease = $2, state = 'running'
         WHERE run_id = $1 AND firing = 8 AND state = 'queued' AND claim_no = 0",
    )
    .bind(run_id)
    .bind(lease_b.lease_no)
    .execute(pool)
    .await?;
    assert_eq!(dispatched.rows_affected(), 1);
    reject_local(pool, &old, 8).await?;
    replace(pool, &lease_b, "owner-c").await?;
    assert_eq!(state(pool, run_id, 8).await?, ("queued".into(), 0, None));
    let claim_c = steps::claim(pool, "takeover", "owner-c", "owner-c", 30_000)
        .await?
        .expect("C claim");
    assert_eq!(claim_c.claim_no, 1);
    reject_local(pool, &old, 8).await?;
    reject_local(pool, &lease_b, 8).await?;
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
    let old = run(pool, "timer-loss").await?;
    let run_id = old.run_id;
    insert_local(pool, &old, 9, Repeat::Never).await?;
    insert_local(pool, &old, 10, Repeat::Safe).await?;
    sqlx::query("INSERT INTO flow.timer (run_id, execution, firing, attempt, kind, shard, due_at) VALUES ($1, 0, 9, 0, 'timeout', $2, clock_timestamp() + interval '1 hour'), ($1, 0, 9, 0, 'cancel_grace', $2, clock_timestamp() + interval '2 hours'), ($1, 0, 10, 0, 'retry', $2, clock_timestamp() + interval '3 hours')").bind(run_id).bind(old.shard).execute(pool).await?;
    let safe_deadline: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT due_at FROM flow.timer WHERE run_id = $1 AND firing = 10 AND kind = 'retry'",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await?;
    replace(pool, &old, "owner-b").await?;
    let never_timers: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow.timer WHERE run_id = $1 AND firing = 9")
            .bind(run_id)
            .fetch_one(pool)
            .await?;
    assert_eq!(never_timers, 0);
    assert_eq!(state(pool, run_id, 9).await?, ("done".into(), 0, None));
    assert_eq!(state(pool, run_id, 10).await?, ("queued".into(), 0, None));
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
    let old = run(pool, "deadline-dominance").await?;
    let run_id = old.run_id;
    insert_local(pool, &old, 20, Repeat::Safe).await?;
    insert_local(pool, &old, 21, Repeat::CheckFirst).await?;
    insert_local(pool, &old, 22, Repeat::Never).await?;
    sqlx::query("INSERT INTO flow.timer (run_id, execution, firing, attempt, kind, shard, due_at) VALUES ($1, 0, 20, 0, 'timeout', $2, TIMESTAMPTZ '2000-01-01 00:00:00+00'), ($1, 0, 21, 0, 'cancel_grace', $2, TIMESTAMPTZ '2000-01-02 00:00:00+00'), ($1, 0, 22, 0, 'timeout', $2, TIMESTAMPTZ '2999-01-01 00:00:00+00')").bind(run_id).bind(old.shard).execute(pool).await?;
    replace(pool, &old, "owner-b").await?;
    for firing in [20, 21] {
        assert_eq!(
            state(pool, run_id, firing).await?,
            ("running".into(), 0, Some(old.lease_no))
        );
    }
    assert_eq!(state(pool, run_id, 22).await?, ("done".into(), 0, None));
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
    reject_local(pool, &old, 22).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn claim_rolls_back_on_lost_result_collision_and_retries_once() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let graph = r#"{"nodes":[]}"#;
    let id = runs::start_compiled(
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
    let slot = shard::for_project("takeover-tests") as usize;
    assert_eq!(old.shard, shard::provision(pool, 1).await?[slot]);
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
async fn stale_owners_and_existing_results_cannot_requeue_running_steps() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    let lease = run(pool, "stale-requeue").await?;
    let id = lease.run_id;
    insert_local(pool, &lease, 1, Repeat::Safe).await?;
    insert_local(pool, &lease, 4, Repeat::CheckFirst).await?;
    let old = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner,
    };
    assert_eq!(takeover::recover(pool, &old, 1).await?, 0);
    sqlx::query(
        "INSERT INTO flow.timer (run_id, execution, firing, attempt, shard, kind, due_at)
         SELECT run_id, execution, firing, attempt, shard, 'timeout', clock_timestamp() - interval '1 second'
         FROM flow.step WHERE run_id = $1",
    )
    .bind(id)
    .execute(pool)
    .await?;
    super::expire(pool, old.shard).await?;
    let fresh = shard::claim(pool, old.shard, "owner-b", &[1], 30_000)
        .await?
        .expect("successor lease");
    let current = runs::view(pool, &fresh, id).await?.expect("current run");
    insert_local(pool, &current, 2, Repeat::Safe).await?;
    sqlx::query("DELETE FROM flow.timer WHERE run_id = $1")
        .bind(id)
        .execute(pool)
        .await?;
    assert_eq!(takeover::recover(pool, &old, 2).await?, 0);
    assert_eq!(takeover::recover(pool, &fresh, 1).await?, 1);
    assert_eq!(takeover::recover(pool, &fresh, 2).await?, 1);
    assert_eq!(takeover::recover(pool, &fresh, 2).await?, 0);
    for firing in [1, 4] {
        assert_eq!(state(pool, id, firing).await?, ("queued".into(), 0, None));
    }
    assert_eq!(
        state(pool, id, 2).await?,
        ("running".into(), 0, Some(fresh.lease_no))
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
