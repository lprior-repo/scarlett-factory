use scarlett_runtime::flow::store::types::{Lease, QueuedStep, Record, Repeat, Save, StepKey};
use scarlett_runtime::flow::store::{codec, inbox, reconcile, recovery, shard, steps, turn};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn start(pool: &PgPool, key: &str) -> Result<(Uuid, Lease, i16, i64), sqlx::Error> {
    let run =
        scarlett_runtime::flow::store::runs::start(pool, "cold-resume", key, "{}", 1, "{}", None)
            .await?;
    let shard_id = shard::for_project("cold-resume");
    let lease = super::lease(pool, run, "engine-a").await?;
    let inbox_id: i64 = sqlx::query_scalar(
        "SELECT inbox_id FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    Ok((run, lease, shard_id, inbox_id))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cold_resume_replays_once_and_fences_ack_loss() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run, old_lease, shard_id, start_message) = start(pool, "ack-loss").await?;
    let key = StepKey {
        run_id: run,
        execution: 0,
        firing: 41,
        attempt: 0,
    };
    let saved = turn::save(
        pool,
        &old_lease,
        &Save {
            applied: vec![start_message],
            records: vec![Record {
                origin: "engine".to_owned(),
                body: "{\"kind\":\"step_started\",\"firing\":41}".to_owned(),
            }],
            steps: vec![QueuedStep {
                firing: key.firing,
                attempt: key.attempt,
                queue: "steps".to_owned(),
                body: "{\"input\":1}".to_owned(),
                machine: "machine-a".to_owned(),
                repeat: Repeat::Never,
            }],
            ..Save::default()
        },
    )
    .await?;
    assert!(saved);

    let worker_claim = steps::claim(pool, "steps", "machine-a", "step-worker", 30_000)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("step was not claimed".into()))?;
    super::expire(pool, shard_id).await?;
    let new_lease = super::lease(pool, run, "engine-b").await?;
    assert_eq!(new_lease.shard, shard_id);

    let rows = sqlx::query(
        "SELECT body FROM flow.record WHERE run_id = $1 AND execution = $2 ORDER BY first_seq",
    )
    .bind(run)
    .bind(new_lease.execution)
    .fetch_all(pool)
    .await?;
    let mut replayed = Vec::new();
    for row in rows {
        let body: Vec<u8> = row.try_get("body")?;
        replayed.extend(codec::decode(&body)?);
    }
    assert_eq!(replayed.len(), 1);
    assert_eq!(
        replayed[0].body,
        "{\"kind\":\"step_started\",\"firing\":41}"
    );
    assert!(reconcile::owed(pool, &new_lease, &[key]).await?);

    let stale_retry = Save {
        applied: vec![start_message],
        records: vec![Record {
            origin: "engine".to_owned(),
            body: "{\"kind\":\"step_started\",\"firing\":41}".to_owned(),
        }],
        steps: vec![QueuedStep {
            firing: key.firing,
            attempt: key.attempt,
            queue: "steps".to_owned(),
            body: "{\"input\":1}".to_owned(),
            machine: "machine-a".to_owned(),
            repeat: Repeat::Never,
        }],
        ..Save::default()
    };
    assert!(!turn::save(pool, &old_lease, &stale_retry).await?);
    assert!(steps::complete(pool, &worker_claim, "{\"ok\":true}").await?);
    let pending = inbox::pending(pool, &new_lease).await?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].body, "{\"ok\":true}");
    assert!(
        turn::save(
            pool,
            &new_lease,
            &Save {
                applied: vec![pending[0].id],
                records: vec![Record {
                    origin: "engine".to_owned(),
                    body: "{\"kind\":\"step_finished\",\"firing\":41}".to_owned(),
                }],
                ..Save::default()
            },
        )
        .await?
    );
    let frames = sqlx::query(
        "SELECT first_seq, count, body FROM flow.record
         WHERE run_id = $1 AND execution = $2 ORDER BY first_seq",
    )
    .bind(run)
    .bind(new_lease.execution)
    .fetch_all(pool)
    .await?;
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0].try_get::<i64, _>("first_seq")?, 0);
    assert_eq!(frames[0].try_get::<i32, _>("count")?, 1);
    assert_eq!(frames[1].try_get::<i64, _>("first_seq")?, 1);
    assert_eq!(frames[1].try_get::<i32, _>("count")?, 1);
    let first: Vec<u8> = frames[0].try_get("body")?;
    let second: Vec<u8> = frames[1].try_get("body")?;
    assert_eq!(
        codec::decode(&first)?[0].body,
        "{\"kind\":\"step_started\",\"firing\":41}"
    );
    assert_eq!(
        codec::decode(&second)?[0].body,
        "{\"kind\":\"step_finished\",\"firing\":41}"
    );

    let row = sqlx::query(
        "SELECT state, count(*) OVER () AS copies FROM flow.step
         WHERE run_id = $1 AND execution = 0 AND firing = 41 AND attempt = 0",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("state")?, "done");
    assert_eq!(row.try_get::<i64, _>("copies")?, 1);
    let inbox_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'step:0:41:0'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(inbox_count, 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cold_recovery_rejects_corrupt_graph_without_snapshot() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (run, lease, _, _) = start(pool, "graph-corruption").await?;
    let original: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.graph WHERE digest = (SELECT graph_digest FROM flow.run WHERE run_id = $1)",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;

    let intact = recovery::load(pool, &lease).await?;
    assert!(intact.snapshot.is_none());
    assert_eq!(intact.next_seq, 0);
    assert!(intact.tail.is_empty());

    sqlx::query(
        "UPDATE flow.graph SET body = set_byte(body, 0, get_byte(body, 0) # 1)
         WHERE digest = (SELECT graph_digest FROM flow.run WHERE run_id = $1)",
    )
    .bind(run)
    .execute(pool)
    .await?;
    match recovery::load(pool, &lease).await {
        Err(sqlx::Error::Protocol(message)) => assert_eq!(message, "graph digest mismatch"),
        Err(error) => panic!("unexpected recovery error: {error}"),
        Ok(_) => panic!("corrupt graph was accepted"),
    }

    sqlx::query(
        "UPDATE flow.graph SET body = $1
         WHERE digest = (SELECT graph_digest FROM flow.run WHERE run_id = $2)",
    )
    .bind(original)
    .bind(run)
    .execute(pool)
    .await?;
    let restored = recovery::load(pool, &lease).await?;
    assert!(restored.snapshot.is_none());
    assert_eq!(restored.next_seq, 0);
    assert!(restored.tail.is_empty());
    Ok(())
}

#[allow(dead_code)]
async fn _uuid(_: Uuid) {}
