#![cfg(feature = "flow-engine")]

use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::Worker,
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "owner-local";

type Test = Result<(), Box<dyn std::error::Error>>;

async fn owner_for(
    pool: &PgPool,
    run: Uuid,
    name: &str,
    machine: &str,
) -> Result<(Owner<StandardPolicy>, i16), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        name.to_owned(),
        machine.to_owned(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

async fn step_count(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn local_noop_owner_loss_is_completed_by_a_different_machine_once() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-{}", Uuid::new_v4());
    let run = owner::start_yaml(
        pool,
        &project,
        "local-noop",
        "nodes: {work: {step: noop}}\n",
        json!({}),
    )
    .await?;

    let (mut first, shard) = owner_for(pool, run, "owner-a", "machine-a").await?;
    first.tick().await?;
    assert_eq!(step_count(pool, run).await?, 1);
    let queued: (String, i64, String, Option<String>) = sqlx::query_as(
        "SELECT state, claim_no, machine, claimed_by FROM flow.step WHERE run_id = $1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(queued.0, "running");
    assert_eq!(queued.1, 0);
    assert_eq!(queued.3, None);
    assert_eq!(queued.2, "");

    drop(first);
    super::expire(pool, shard).await?;
    let (mut second, _) = owner_for(pool, run, "owner-b", "machine-b").await?;
    second.tick().await?;
    assert_eq!(step_count(pool, run).await?, 1);
    let still_queued: (String, i64, Option<String>) =
        sqlx::query_as("SELECT state, claim_no, claimed_by FROM flow.step WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await?;
    assert_eq!(still_queued, ("queued".into(), 0, None));

    let worker = Worker {
        pool: pool.to_owned(),
        machine: "machine-c".into(),
        owner: "worker-c".into(),
        model: None,
        judge: None,
        publish: None,
    };
    assert!(worker.tick("local_lease").await?);
    assert!(!worker.tick("local_lease").await?);
    second.tick().await?;

    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(
        sqlx::query_scalar::<_, i32>("SELECT execution FROM flow.run WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await?,
        0,
    );
    assert_eq!(report["outcomes"][0]["attempts"], 1);
    let frames = report["timeline"].as_array().ok_or("missing timeline")?;
    let started = frames
        .iter()
        .flat_map(|frame| frame["events"].as_array().into_iter().flatten())
        .filter(|event| event["kind"] == "step_started")
        .count();
    let finished = frames
        .iter()
        .flat_map(|frame| frame["events"].as_array().into_iter().flatten())
        .filter(|event| event["kind"] == "finished")
        .count();
    assert_eq!((started, finished), (1, 1));
    assert_eq!(step_count(pool, run).await?, 1);
    Ok(())
}
