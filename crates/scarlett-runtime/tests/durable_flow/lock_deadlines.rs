use std::{future::Future, time::Duration};

use scarlett_runtime::flow::store::{
    inbox, runs, shard, steps, takeover, timers, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, ShardLease, StepKey},
};
use sqlx::PgPool;

async fn dispatch(pool: &PgPool, count: i64) -> Result<(ShardLease, Lease), sqlx::Error> {
    let project = "lock-deadlines";
    let shards = shard::provision(pool, 1).await?;
    let id = shards[shard::for_project(project) as usize];
    let graph = r#"{"nodes":[]}"#;
    let run = runs::start_compiled(
        pool,
        project,
        "run",
        graph,
        &super::pack(graph),
        1,
        "{}",
        None,
    )
    .await?;
    let owner = shard::claim(pool, id, "original", &[1], 30_000)
        .await?
        .expect("dedicated shard available");
    assert!(owner.lease_no > 0);
    let mut lease = runs::view(pool, &owner, run).await?.expect("live run");
    let save = Save {
        applied: vec![inbox::pending(pool, &lease).await?[0].id],
        records: vec![Record {
            origin: "engine".into(),
            body: r#"{"dispatched":true}"#.into(),
        }],
        steps: (1..=count)
            .map(|firing| QueuedStep {
                firing,
                attempt: 0,
                queue: "local_lease".into(),
                machine: String::new(),
                repeat: Repeat::Safe,
                body: "{}".into(),
            })
            .collect(),
        local: (1..=count).map(|firing| (firing, 0)).collect(),
        ..Save::default()
    };
    assert!(turn::save(pool, &lease, &save).await?);
    lease.next_seq += 1;
    Ok((owner, lease))
}

async fn across_deadline<T>(
    pool: &PgPool,
    lease: &Lease,
    timed: i64,
    operation: impl Future<Output = Result<T, sqlx::Error>>,
) -> Result<T, sqlx::Error> {
    let mut lock = pool.begin().await?;
    let holder: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM flow.step
         WHERE run_id = $1 AND firing = 1 AND state = 'running' AND local_lease = $2
         FOR UPDATE",
    )
    .bind(lease.run_id)
    .bind(lease.lease_no)
    .fetch_one(&mut *lock)
    .await?;
    let inserted = sqlx::query(
        "INSERT INTO flow.timer (run_id, shard, execution, firing, attempt, kind, due_at)
         SELECT run_id, shard, execution, firing, attempt, 'timeout',
                statement_timestamp() + interval '800 milliseconds'
         FROM flow.step WHERE run_id = $1 AND firing BETWEEN 1 AND $2",
    )
    .bind(lease.run_id)
    .bind(timed)
    .execute(pool)
    .await?;
    assert_eq!(inserted.rows_affected(), timed as u64);

    let blocked = async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT 1 FROM pg_stat_activity
                     WHERE datname = current_database() AND wait_event_type = 'Lock'
                       AND $1 = ANY(pg_blocking_pids(pid))
                 )",
            )
            .bind(holder)
            .fetch_one(pool)
            .await?;
            if waiting {
                return Ok::<_, sqlx::Error>(());
            }
        }
    };
    tokio::pin!(operation);
    tokio::select! {
        _ = &mut operation => panic!("operation finished while the step was locked"),
        probe = tokio::time::timeout(Duration::from_secs(2), blocked) => {
            probe.expect("operation did not block on the step")?;
        }
    }
    sqlx::query(
        "SELECT pg_sleep_until(max(due_at)) FROM flow.timer
         WHERE run_id = $1 HAVING min(due_at) > clock_timestamp()",
    )
    .bind(lease.run_id)
    .fetch_one(&mut *lock)
    .await?;
    lock.commit().await?;
    tokio::time::timeout(Duration::from_secs(5), operation)
        .await
        .expect("operation did not finish after unlock")
}

async fn saved_state(pool: &PgPool, lease: &Lease) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_array(r, s,
             (SELECT jsonb_agg(l ORDER BY l.first_seq) FROM flow.record l WHERE l.run_id = r.run_id),
             (SELECT jsonb_agg(i ORDER BY i.inbox_id) FROM flow.inbox i WHERE i.run_id = r.run_id)
         )::text
         FROM flow.run r JOIN flow.step s USING (run_id) WHERE r.run_id = $1",
    )
    .bind(lease.run_id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn worker_complete_locks_run_before_step() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (_owner, lease) = dispatch(pool, 1).await?;
    sqlx::query("UPDATE flow.step SET state = 'queued', local_lease = NULL WHERE run_id = $1")
        .bind(lease.run_id)
        .execute(pool)
        .await?;
    let claim = steps::claim(pool, "local_lease", "machine", "worker", 30_000)
        .await?
        .expect("claimed step");
    assert_eq!(claim.key.run_id, lease.run_id);
    let mut run_lock = pool.begin().await?;
    let holder: i32 = sqlx::query_scalar(
        "SELECT pg_backend_pid() FROM flow.run WHERE run_id = $1 FOR UPDATE",
    )
    .bind(lease.run_id)
    .fetch_one(&mut *run_lock)
    .await?;
    let operation = steps::complete(pool, &claim, r#"{"done":true}"#);
    tokio::pin!(operation);
    let blocked = async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                     SELECT 1 FROM pg_stat_activity
                     WHERE datname = current_database() AND wait_event_type = 'Lock'
                       AND $1 = ANY(pg_blocking_pids(pid))
                 )",
            )
            .bind(holder)
            .fetch_one(pool)
            .await?;
            if waiting {
                return Ok::<_, sqlx::Error>(());
            }
        }
    };
    tokio::select! {
        _ = &mut operation => panic!("complete finished while the run row was locked"),
        probe = tokio::time::timeout(Duration::from_secs(2), blocked) => {
            probe.expect("complete did not block on the run row")?;
        }
    }
    run_lock.commit().await?;
    let completed = tokio::time::timeout(Duration::from_secs(5), operation)
        .await
        .expect("complete did not finish after the run lock was released")?;
    assert!(completed);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step WHERE run_id = $1 AND firing = 1",
    )
    .bind(lease.run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(state, "done");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn local_completion_rechecks_timeout_after_step_lock() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (owner, lease) = dispatch(pool, 1).await?;
    let before = saved_state(pool, &lease).await?;
    let key = StepKey {
        run_id: lease.run_id,
        execution: lease.execution,
        firing: 1,
        attempt: 0,
    };
    let completion = Save {
        records: vec![Record {
            origin: "host".into(),
            body: r#"{"completed":1}"#.into(),
        }],
        completed: vec![(key, 0)],
        ..Save::default()
    };
    let result = across_deadline(pool, &lease, 1, turn::save(pool, &lease, &completion)).await;
    assert!(
        matches!(&result, Err(sqlx::Error::Protocol(reason)) if reason == "completion mismatch"),
        "unexpected completion result: {result:?}"
    );
    assert_eq!(saved_state(pool, &lease).await?, before);
    assert_eq!(
        timers::due(pool, &owner, 2).await?,
        [(key, String::from("timeout"))]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn takeover_advances_past_a_full_page_that_expired_while_locked() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (old, lease) = dispatch(pool, 513).await?;
    super::expire(pool, old.shard).await?;
    let owner = across_deadline(
        pool,
        &lease,
        512,
        shard::claim(pool, old.shard, "successor", &[1], 30_000),
    )
    .await?
    .expect("takeover succeeded");
    assert!(owner.lease_no > old.lease_no);
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE firing BETWEEN 1 AND 512 AND state = 'running'
                                    AND local_lease = $2 AND claim_no = 0),
                count(*) FILTER (WHERE firing = 513 AND state = 'queued'
                                    AND local_lease IS NULL AND claim_no = 0)
         FROM flow.step WHERE run_id = $1",
    )
    .bind(lease.run_id)
    .bind(old.lease_no)
    .fetch_one(pool)
    .await?;
    assert_eq!(counts, (512, 1));
    assert_eq!(takeover::recover(pool, &owner, 513).await?, 0);
    let current = runs::view(pool, &owner, lease.run_id)
        .await?
        .expect("live run");
    assert!(inbox::pending(pool, &current).await?.is_empty());
    let due = timers::due(pool, &owner, 513).await?;
    assert_eq!(due.len(), 512);
    for (firing, (key, kind)) in (1..=512).zip(&due) {
        assert_eq!(key.firing, firing);
        assert_eq!(kind, "timeout");
    }
    let claim = || steps::claim(pool, "local_lease", "machine", "worker", 30_000);
    assert_eq!(claim().await?.expect("queued tail").key.firing, 513);
    assert!(claim().await?.is_none());
    let timeout = Save {
        records: vec![Record {
            origin: "engine".into(),
            body: r#"{"timeouts":512}"#.into(),
        }],
        fired: due
            .into_iter()
            .map(|(key, kind)| (key.firing, key.attempt, kind))
            .collect(),
        ..Save::default()
    };
    assert!(turn::save(pool, &current, &timeout).await?);
    assert!(timers::due(pool, &owner, 513).await?.is_empty());
    assert!(claim().await?.is_none());
    let dropped: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id = $1 AND firing BETWEEN 1 AND 512
         AND state = 'dropped' AND local_lease IS NULL AND claim_no = 0",
    )
    .bind(lease.run_id)
    .fetch_one(pool)
    .await?;
    assert_eq!(dropped, 512);
    Ok(())
}
