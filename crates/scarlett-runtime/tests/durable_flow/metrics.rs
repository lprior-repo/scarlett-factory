use scarlett_runtime::flow::store::{observability, runs, shard};
use uuid::Uuid;

#[tokio::test]
#[ignore]
async fn unsupported_reports_fresh_unknown_running_versions() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    shard::provision(pool, 7).await?;
    runs::start_compiled(
        pool,
        "metrics-unsupported-fresh",
        "run",
        "{}",
        &super::pack("{}"),
        7,
        "{}",
        None,
    )
    .await?;

    assert_eq!(observability::unsupported(pool, &[1]).await?, vec![(7, 1)]);
    assert!(observability::unsupported(pool, &[7]).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn unsupported_races_expiring_owner_lease_without_stale_alerts() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    shard::provision(pool, 8).await?;
    let run = runs::start_compiled(
        pool,
        "metrics-unsupported-race",
        "run",
        "{}",
        &super::pack("{}"),
        8,
        "{}",
        None,
    )
    .await?;
    let run_shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let owner = shard::claim(pool, run_shard, "metrics-owner", &[8], 5_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("metrics shard claim failed".into()))?;

    assert!(observability::unsupported(pool, &[1]).await?.is_empty());
    sqlx::query(
        "UPDATE flow.shard
         SET lease_until = clock_timestamp() - interval '1 second'
         WHERE shard = $1 AND lease_no = $2 AND lease_owner = $3",
    )
    .bind(owner.shard)
    .bind(owner.lease_no)
    .bind(&owner.owner)
    .execute(pool)
    .await?;
    assert_eq!(observability::unsupported(pool, &[1]).await?, vec![(8, 1)]);
    Ok(())
}

async fn start(pool: &sqlx::PgPool, project: &str, key: &str) -> Result<Uuid, sqlx::Error> {
    crate::seed_run(pool, project, key, "{\"nodes\":[]}", 1, "{}", None).await
}

#[tokio::test]
#[ignore]
async fn sample_reports_waiting_by_shard_and_queue_age_without_worker_states()
-> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let first_project = "metrics-waiting-first";
    let shards = shard::provision(pool, 1).await?;
    let first_slot = shard::for_project(first_project);
    let second_project = (0..100)
        .map(|n| format!("metrics-waiting-second-{n}"))
        .find(|project| shard::for_project(project) != first_slot)
        .expect("distinct shard fixture project");
    let first = start(pool, first_project, "run").await?;
    let second = start(pool, &second_project, "run").await?;
    let halted = start(pool, "metrics-halted", "run").await?;
    let first_shard = shards[first_slot as usize];
    let second_shard = shards[shard::for_project(&second_project) as usize];

    for (run_id, firing, queue, state, age) in [
        (first, 1_i64, "model", "queued", 11_i64),
        (first, 2_i64, "model", "queued", 7_i64),
        (first, 3_i64, "cpu", "queued", 5_i64),
        (first, 4_i64, "model", "running", 3600_i64),
        (first, 5_i64, "cpu", "done", 3600_i64),
        (second, 1_i64, "model", "queued", 3_i64),
        (second, 2_i64, "model", "running", 3600_i64),
        (second, 3_i64, "cpu", "dropped", 3600_i64),
    ] {
        let shard_no = if run_id == first {
            first_shard
        } else {
            second_shard
        };
        sqlx::query(
            "INSERT INTO flow.step
             (run_id, execution, firing, attempt, shard, queue, machine, repeat, body, state, created_at)
             VALUES ($1, 0, $2, 0, $3, $4, 'worker-a', 'safe', $5, $6, clock_timestamp() - $7 * interval '1 second')",
        )
        .bind(run_id)
        .bind(firing)
        .bind(shard_no)
        .bind(queue)
        .bind(super::pack("{}"))
        .bind(state)
        .bind(age)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
         VALUES ($1, $2, 'metrics-1', $3), ($1, $2, 'metrics-2', $3)",
    )
    .bind(first_shard)
    .bind(first)
    .bind(super::pack("{}"))
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
         VALUES ($1, $2, 'metrics-halted', $3)",
    )
    .bind(shards[shard::for_project("metrics-halted") as usize])
    .bind(halted)
    .bind(super::pack("{}"))
    .execute(pool)
    .await?;
    sqlx::query("UPDATE flow.inbox SET applied_at = clock_timestamp() WHERE run_id = $1")
        .bind(halted)
        .execute(pool)
        .await?;

    sqlx::query(
        "UPDATE flow.run SET status = 'halted', finished_at = clock_timestamp() WHERE run_id = $1",
    )
    .bind(halted)
    .execute(pool)
    .await?;

    let metrics = observability::sample(pool).await?;
    let waiting = metrics.waiting;
    assert_eq!(waiting.len(), 64);
    assert_eq!(
        waiting
            .iter()
            .find(|(shard_no, _)| *shard_no == first_shard)
            .map(|(_, count)| *count),
        Some(3)
    );
    assert_eq!(
        waiting
            .iter()
            .find(|(shard_no, _)| *shard_no == second_shard)
            .map(|(_, count)| *count),
        Some(1)
    );
    assert_eq!(
        waiting
            .iter()
            .filter(|(shard_no, count)| *shard_no != first_shard
                && *shard_no != second_shard
                && *count == 0)
            .count(),
        62
    );

    let mut ages = metrics.queue_age_ms;
    ages.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(ages.len(), 2);
    assert_eq!(ages[0].0, "cpu");
    assert!(ages[0].1 >= 4_000);
    assert_eq!(ages[1].0, "model");
    assert!(ages[1].1 >= 10_000);
    assert_eq!(metrics.halted, 1);
    Ok(())
}

#[test]
fn counters_track_successful_runs_and_refused_runs() {
    let counters = observability::Counters::default();
    assert_eq!(counters.counts(), (0, 0, 0));
    counters.committed(2);
    assert_eq!(counters.counts(), (1, 2, 0));
    counters.committed(1);
    assert_eq!(counters.counts(), (2, 3, 0));
    counters.refused(3);
    assert_eq!(counters.counts(), (2, 3, 3));
}
