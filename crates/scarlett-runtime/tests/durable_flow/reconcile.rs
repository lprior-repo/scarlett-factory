use scarlett_runtime::flow::store::{
    reconcile, runs, steps,
    types::{Lease, Repeat, StepClaim, StepKey},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn start_and_claim(pool: &PgPool, key: &str) -> Result<(Uuid, Lease), sqlx::Error> {
    let run = runs::start(pool, "reconcile", key, "{}", 1, "{}", None).await?;
    let lease = super::lease(pool, run, "reconcile-owner").await?;
    Ok((run, lease))
}

async fn insert_step(pool: &PgPool, key: StepKey, state: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.step
         (run_id, execution, firing, attempt, shard, queue, body, repeat, machine, state)
         SELECT $1, $2, $3, $4, shard, 'q', $6, 'safe', 'm', $5
         FROM flow.run WHERE run_id = $1",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(state)
    .bind(super::pack("{}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_step_repeat(
    pool: &PgPool,
    key: StepKey,
    state: &str,
    repeat: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.step
         (run_id, execution, firing, attempt, shard, queue, body, repeat, machine, state)
         SELECT $1, $2, $3, $4, shard, 'q', $6, $7, 'm', $5
         FROM flow.run WHERE run_id = $1",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(state)
    .bind(super::pack("{}"))
    .bind(repeat)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn every_step_state_is_owed_without_requeue_or_state_change() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease) = start_and_claim(&db.pool, "states").await?;
    let mut keys = Vec::new();
    for (firing, state) in [(0, "queued"), (1, "running"), (2, "done"), (3, "dropped")] {
        let key = StepKey {
            run_id: run,
            execution: lease.execution,
            firing,
            attempt: 0,
        };
        insert_step(&db.pool, key, state).await?;
        keys.push(key);
    }

    assert!(reconcile::owed(&db.pool, &lease, &keys).await?);
    let rows = sqlx::query(
        "SELECT firing, state, claim_no, claimed_by, claim_until
         FROM flow.step WHERE run_id = $1 ORDER BY firing",
    )
    .bind(run)
    .fetch_all(&db.pool)
    .await?;
    assert_eq!(rows.len(), 4);
    for (row, expected) in rows.iter().zip(["queued", "running", "done", "dropped"]) {
        assert_eq!(row.try_get::<String, _>("state")?, expected);
        assert_eq!(row.try_get::<i64, _>("claim_no")?, 0);
        assert!(row.try_get::<Option<String>, _>("claimed_by")?.is_none());
        assert!(
            row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("claim_until")?
                .is_none()
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn missing_key_halts_atomically_and_leaves_existing_step_untouched() -> Result<(), sqlx::Error>
{
    let db = super::fixture().await?;
    let (run, lease) = start_and_claim(&db.pool, "missing").await?;
    let present = StepKey {
        run_id: run,
        execution: lease.execution,
        firing: 7,
        attempt: 2,
    };
    insert_step(&db.pool, present, "running").await?;
    sqlx::query("UPDATE flow.step SET claim_no = 1, claimed_by = 'late-worker', claim_until = clock_timestamp() + interval '1 hour' WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4")
        .bind(present.run_id)
        .bind(present.execution)
        .bind(present.firing)
        .bind(present.attempt)
        .execute(&db.pool)
        .await?;
    let late_claim = StepClaim {
        key: present,
        claim_no: 1,
        owner: "late-worker".into(),
        body: "{}".into(),
        signal: None,
        repeat: Repeat::Safe,
    };
    let missing = StepKey {
        run_id: run,
        execution: lease.execution,
        firing: 8,
        attempt: 2,
    };

    assert!(!reconcile::owed(&db.pool, &lease, &[present, missing]).await?);
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(status, "halted");
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(present.run_id)
    .bind(present.execution)
    .bind(present.firing)
    .bind(present.attempt)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(state, "dropped");
    assert!(
        steps::claim(&db.pool, "q", "m", "new-worker", 60_000)
            .await?
            .is_none()
    );
    assert!(!steps::complete(&db.pool, &late_claim, "{}").await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn stale_lease_is_false_and_wrong_execution_is_error_without_interference()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease) = start_and_claim(&db.pool, "fences").await?;
    let key = StepKey {
        run_id: run,
        execution: lease.execution,
        firing: 1,
        attempt: 0,
    };
    insert_step(&db.pool, key, "queued").await?;

    super::expire(&db.pool, lease.shard).await?;
    assert!(!reconcile::owed(&db.pool, &lease, &[key]).await?);
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(status, "running");

    let mut wrong = lease;
    wrong.execution += 1;
    let error = reconcile::owed(&db.pool, &wrong, &[key]).await.unwrap_err();
    assert!(matches!(error, sqlx::Error::Protocol(_)));
    let state: String = sqlx::query_scalar(
        "SELECT state FROM flow.step WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(state, "queued");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn wrong_run_key_is_rejected_without_mutating_the_live_run() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease) = start_and_claim(&db.pool, "wrong-run").await?;
    let key = StepKey {
        run_id: Uuid::new_v4(),
        execution: lease.execution,
        firing: 1,
        attempt: 0,
    };
    let error = reconcile::owed(&db.pool, &lease, &[key]).await.unwrap_err();
    assert!(matches!(error, sqlx::Error::Protocol(_)));
    let status: String = sqlx::query_scalar("SELECT status FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(status, "running");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn mixed_owed_set_rejects_missing_without_requeue_or_loss() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let (run, lease) = start_and_claim(&db.pool, "mixed-missing").await?;
    let terminal = StepKey {
        run_id: run,
        execution: lease.execution,
        firing: 10,
        attempt: 0,
    };
    let safe = StepKey {
        run_id: run,
        execution: lease.execution,
        firing: 11,
        attempt: 0,
    };
    let never = StepKey {
        run_id: run,
        execution: lease.execution,
        firing: 12,
        attempt: 0,
    };
    let missing = StepKey {
        run_id: run,
        execution: lease.execution,
        firing: 13,
        attempt: 0,
    };
    insert_step(&db.pool, terminal, "done").await?;
    insert_step_repeat(&db.pool, safe, "queued", "safe").await?;
    insert_step_repeat(&db.pool, never, "queued", "never").await?;
    let check_first = StepKey {
        run_id: run,
        execution: lease.execution,
        firing: 14,
        attempt: 0,
    };
    insert_step_repeat(&db.pool, check_first, "queued", "check_first").await?;
    sqlx::query("UPDATE flow.step SET repeat = 'never' WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4")
        .bind(never.run_id).bind(never.execution).bind(never.firing).bind(never.attempt)
        .execute(&db.pool).await?;
    assert!(
        !reconcile::owed(
            &db.pool,
            &lease,
            &[terminal, safe, never, check_first, missing]
        )
        .await?
    );
    let rows = sqlx::query("SELECT firing, state, repeat, claim_no, claimed_by, claim_until FROM flow.step WHERE run_id = $1 ORDER BY firing")
        .bind(run).fetch_all(&db.pool).await?;
    assert_eq!(rows.len(), 4);
    for (row, (firing, state, repeat)) in rows.iter().zip([
        (10_i64, "done", "safe"),
        (11_i64, "dropped", "safe"),
        (12_i64, "dropped", "never"),
        (14_i64, "dropped", "check_first"),
    ]) {
        assert_eq!(row.try_get::<i64, _>("firing")?, firing);
        assert_eq!(row.try_get::<String, _>("state")?, state);
        assert_eq!(row.try_get::<String, _>("repeat")?, repeat);
        assert_eq!(row.try_get::<i64, _>("claim_no")?, 0);
        assert!(row.try_get::<Option<String>, _>("claimed_by")?.is_none());
        assert!(
            row.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("claim_until")?
                .is_none()
        );
    }
    Ok(())
}
