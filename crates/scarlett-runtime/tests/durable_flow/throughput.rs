use std::time::Instant;

use scarlett_runtime::flow::store::{
    codec, runs, shard, turn,
    types::{Lease, QueuedStep, Record, Repeat, Save, StepKey},
};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const STEPS: usize = 9;
const MAX_WORKFLOWS: usize = 512;

struct Measurement {
    workflows: usize,
    commits: usize,
    steps: usize,
    elapsed: std::time::Duration,
}

fn step(firing: i64) -> QueuedStep {
    QueuedStep {
        firing,
        attempt: 0,
        queue: "local".to_owned(),
        body: "{}".to_owned(),
        machine: String::new(),
        repeat: Repeat::Never,
    }
}

fn record(firing: usize) -> Record {
    Record {
        origin: "engine".to_owned(),
        body: format!("{{\"step\":{firing}}}"),
    }
}

fn completion(lease: &Lease, firing: i64) -> (StepKey, i64) {
    (
        StepKey {
            run_id: lease.run_id,
            execution: lease.execution,
            firing,
            attempt: 0,
        },
        0,
    )
}

async fn run(pool: &PgPool, workflows: usize, benchmark: bool) -> Result<Measurement, sqlx::Error> {
    assert!(workflows > 0 && workflows <= MAX_WORKFLOWS);
    let owner = format!("throughput-{}", Uuid::new_v4());
    let project = format!("throughput-{}", Uuid::new_v4());
    let shard_id = shard::provision(pool, 1).await?[shard::for_project(&project) as usize];
    let shard_lease = shard::claim(pool, shard_id, &owner, &[1], 120_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("throughput shard unavailable".to_owned()))?;
    let graph = "{\"steps\":9}";
    let input = "{}";
    let mut leases = Vec::with_capacity(workflows);
    let mut starts = Vec::with_capacity(workflows);
    for n in 0..workflows {
        let run_id =
            crate::seed_run(pool, &project, &format!("run-{n}"), graph, 1, input, None).await?;
        let start_id: i64 = sqlx::query_scalar(
            "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
        )
        .bind(run_id)
        .fetch_one(pool)
        .await?;
        let lease = runs::view(pool, &shard_lease, run_id)
            .await?
            .ok_or_else(|| sqlx::Error::Protocol("throughput run unavailable".to_owned()))?;
        starts.push(start_id);
        leases.push(lease);
    }

    let started = Instant::now();
    let mut commits = 0;
    let mut first = Vec::with_capacity(workflows);
    for index in 0..workflows {
        first.push(Save {
            applied: vec![starts[index]],
            records: vec![record(0)],
            steps: vec![step(0)],
            local: vec![(0, 0)],
            ..Save::default()
        });
    }
    let first_refs: Vec<_> = leases
        .iter()
        .zip(&first)
        .map(|(lease, save)| (lease, save))
        .collect();
    for batch in first_refs.chunks(512) {
        assert!(turn::save_batch(pool, batch).await?);
        commits += 1;
    }
    for lease in &mut leases {
        lease.next_seq += 1;
    }
    for firing in 1..STEPS {
        let mut saves = Vec::with_capacity(workflows);
        for lease in &leases {
            saves.push(Save {
                completed: vec![completion(lease, (firing - 1) as i64)],
                records: vec![record(firing)],
                steps: vec![step(firing as i64)],
                local: vec![(firing as i64, 0)],
                ..Save::default()
            });
        }
        let refs: Vec<_> = leases
            .iter()
            .zip(&saves)
            .map(|(lease, save)| (lease, save))
            .collect();
        for batch in refs.chunks(512) {
            assert!(turn::save_batch(pool, batch).await?);
            commits += 1;
        }
        for lease in &mut leases {
            lease.next_seq += 1;
        }
    }
    let mut finish = Vec::with_capacity(workflows);
    for lease in &leases {
        finish.push(Save {
            completed: vec![completion(lease, (STEPS - 1) as i64)],
            records: vec![record(STEPS)],
            finish: Some(("success".to_owned(), "{}".to_owned())),
            ..Save::default()
        });
    }
    let finish_refs: Vec<_> = leases
        .iter()
        .zip(&finish)
        .map(|(lease, save)| (lease, save))
        .collect();
    for batch in finish_refs.chunks(512) {
        assert!(turn::save_batch(pool, batch).await?);
        commits += 1;
    }
    let elapsed = started.elapsed();

    let ids: Vec<Uuid> = leases.iter().map(|lease| lease.run_id).collect();
    let rows = sqlx::query("SELECT run_id, status, next_seq, log_bytes FROM flow.run WHERE run_id = ANY($1::uuid[]) ORDER BY run_id")
        .bind(&ids)
        .fetch_all(pool)
        .await?;
    assert_eq!(rows.len(), workflows);
    for row in rows {
        let status: String = row.try_get("status")?;
        let next_seq: i64 = row.try_get("next_seq")?;
        let log_bytes: i64 = row.try_get("log_bytes")?;
        assert_eq!(status, "success");
        assert_eq!(next_seq, (STEPS + 1) as i64);
        let expected_bytes: i64 = (0..=STEPS)
            .map(|firing| {
                codec::encode(&[record(firing)])
                    .expect("encode throughput record")
                    .len() as i64
            })
            .sum();
        assert_eq!(log_bytes, expected_bytes);
    }
    let record_rows = sqlx::query("SELECT run_id, first_seq, body FROM flow.record WHERE run_id = ANY($1::uuid[]) ORDER BY run_id, first_seq")
        .bind(&ids)
        .fetch_all(pool)
        .await?;
    assert_eq!(record_rows.len(), workflows * (STEPS + 1));
    for row in &record_rows {
        let body: Vec<u8> = row.try_get("body")?;
        let records = codec::decode(&body)?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].origin, "engine");
        let first_seq: i64 = row.try_get("first_seq")?;
        assert!((0..=(STEPS as i64)).contains(&first_seq));
        let expected = format!("{{\"step\":{first_seq}}}");
        assert_eq!(records[0].body, expected);
    }
    let done: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM flow.step WHERE run_id = ANY($1::uuid[])
         AND state = 'done' AND claim_no = 0 AND local_lease IS NULL",
    )
    .bind(&ids)
    .fetch_one(pool)
    .await?;
    assert_eq!(done, (workflows * STEPS) as i64);
    let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM flow.step WHERE run_id = ANY($1::uuid[]) AND state IN ('queued', 'running')")
        .bind(&ids)
        .fetch_one(pool)
        .await?;
    let timers: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM flow.timer WHERE run_id = ANY($1::uuid[])")
            .bind(&ids)
            .fetch_one(pool)
            .await?;
    assert_eq!(remaining, 0);
    assert_eq!(timers, 0);
    let measurement = Measurement {
        workflows,
        commits,
        steps: workflows * STEPS,
        elapsed,
    };
    if benchmark {
        let rate = measurement.workflows as f64 / measurement.elapsed.as_secs_f64();
        assert!(
            rate >= 1_500.0,
            "throughput {:.1} workflows/s below release gate",
            rate
        );
        eprintln!(
            "throughput: {:.1} workflows/s, commits={}, steps={}, elapsed={:?}",
            rate, measurement.commits, measurement.steps, measurement.elapsed
        );
    }
    Ok(measurement)
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn quick_correctness() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let measurement = run(&db.pool, 1, false).await?;
    assert_eq!(measurement.commits, STEPS + 1);
    assert_eq!(measurement.steps, STEPS);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL and SCARLETT_THROUGHPUT_RELEASE=1"]
async fn release_throughput_gate() -> Result<(), sqlx::Error> {
    assert_eq!(
        std::env::var("SCARLETT_THROUGHPUT_RELEASE").as_deref(),
        Ok("1"),
        "set SCARLETT_THROUGHPUT_RELEASE=1 to run the release gate"
    );
    if cfg!(debug_assertions) {
        return Err(sqlx::Error::Protocol(
            "release throughput gate requires a release build".to_owned(),
        ));
    }
    let workflows = std::env::var("SCARLETT_THROUGHPUT_WORKFLOWS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(MAX_WORKFLOWS)
        .min(MAX_WORKFLOWS);
    let db = super::fixture().await?;
    run(&db.pool, workflows, true).await?;
    Ok(())
}
