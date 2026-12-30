#![cfg(feature = "flow-engine")]

use scarlett_runtime::flow::{
    owner::{self, ENGINE_VERSION},
    steps::{Worker, workspace::Workspaces},
    store::{self, runs, shard},
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const MACHINE: &str = "versions-machine";
const STEP_QUEUE: &str = "sandbox";
const SCOPE_QUEUE: &str = "sandbox";

type Test = Result<(), Box<dyn std::error::Error>>;

async fn run_pair(pool: &PgPool) -> Result<(Uuid, Uuid), sqlx::Error> {
    let legacy = runs::start(pool, "owner-versions", "legacy", "{}", 7, "{}", None).await?;
    let versioned_shards = shard::provision(pool, 7).await?;
    let slot = shard::for_project("owner-versions") as usize;
    let versioned = runs::start_versioned(
        pool,
        "owner-versions",
        "unsupported",
        "{}",
        &super::pack("{}"),
        7,
        "{}",
        None,
    )
    .await?;
    let legacy_shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(legacy)
        .fetch_one(pool)
        .await?;
    let versioned_shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(versioned)
        .fetch_one(pool)
        .await?;
    assert_eq!(legacy_shard, shard::for_project("owner-versions"));
    assert!(legacy_shard < 64);
    assert_eq!(versioned_shard, versioned_shards[slot]);
    assert!(versioned_shard >= 64);
    assert_ne!(ENGINE_VERSION, 7);
    Ok((legacy, versioned))
}

async fn seed_rows(pool: &PgPool, runs: (Uuid, Uuid)) -> Test {
    let body = super::pack(&serde_json::to_string(&json!({
        "kind": "process",
        "node": "legacy-version",
        "config": {},
        "inputs": [],
        "generation": 0,
        "scope": 0,
        "workspace": null
    }))?);
    for (firing, run) in [(1_i64, runs.0), (2, runs.1)] {
        sqlx::query(
            "INSERT INTO flow.step
                (run_id, execution, firing, attempt, shard, queue, machine, repeat, body)
             SELECT run_id, 0, $2, 0, shard, $3, $4, 'safe', $5
             FROM flow.run WHERE run_id = $1",
        )
        .bind(run)
        .bind(firing)
        .bind(STEP_QUEUE)
        .bind(MACHINE)
        .bind(&body)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO flow.scope
                (run_id, execution, scope, instance, shard, queue, state, machine)
             SELECT run_id, 0, 1, 1, shard, $2, 'acquiring', $3
             FROM flow.run WHERE run_id = $1",
        )
        .bind(run)
        .bind(SCOPE_QUEUE)
        .bind(MACHINE)
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn each_engine_recovers_its_own_work_on_a_machine_already_marked_lost() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let pair = run_pair(pool).await?;
    seed_rows(pool, pair).await?;
    let run = owner::start_yaml(
        pool,
        "owner-versions",
        "current",
        "nodes: {hold: {step: ask, config: {question: wait}}}",
        json!({}),
    )
    .await?;
    sqlx::query(
        "INSERT INTO flow.machine (machine,seen_at,lost_at)
         VALUES ($1,now()-interval '20 minutes',now()-interval '2 minutes')",
    )
    .bind(MACHINE)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO flow.scope (run_id,execution,scope,instance,shard,queue,state,machine)
         SELECT run_id,0,1,1,shard,$2,'releasing',$3 FROM flow.run WHERE run_id=$1",
    )
    .bind(run)
    .bind(SCOPE_QUEUE)
    .bind(MACHINE)
    .execute(pool)
    .await?;
    let mut service = owner::Owner::new(
        pool.to_owned(),
        "current".into(),
        "other".into(),
        owner::StandardPolicy::default(),
    );
    let stop = tokio_util::sync::CancellationToken::new();
    let mut task = Box::pin(service.run(stop.clone()));
    let observe = async {
        loop {
            let done: bool = sqlx::query_scalar(
                "SELECT state='released' FROM flow.scope WHERE run_id=$1 AND scope=1",
            )
            .bind(run)
            .fetch_one(pool)
            .await?;
            if done {
                return Ok::<_, sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        exit = &mut task => return Err(format!("owner exited: {exit:?}").into()),
        result = tokio::time::timeout(std::time::Duration::from_secs(5), observe) => result??,
    }
    stop.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(5), task).await??;
    let unchanged: bool = sqlx::query_scalar(
        "SELECT lost_at < now()-interval '1 minute'
          AND (SELECT count(*) FROM flow.scope WHERE machine=$1 AND state='acquiring')=2
          AND (SELECT count(*) FROM flow.step WHERE machine=$1 AND state='queued')=2
         FROM flow.machine WHERE machine=$1",
    )
    .bind(MACHINE)
    .fetch_one(pool)
    .await?;
    assert!(unchanged);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn owner_ticks_skip_legacy_and_unsupported_versions_but_unfiltered_claims_take_them() -> Test
{
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let runs = run_pair(pool).await?;
    seed_rows(pool, runs).await?;

    let worker = Worker {
        pool: pool.to_owned(),
        machine: MACHINE.into(),
        owner: "version-worker".into(),
        model: None,
        judge: None,
        publish: None,
    };
    assert!(!worker.tick(STEP_QUEUE).await?);
    let step_claims = [
        store::steps::claim(pool, STEP_QUEUE, MACHINE, "unfiltered-step-a", 30_000)
            .await?
            .ok_or("legacy step was not claimable")?,
        store::steps::claim(pool, STEP_QUEUE, MACHINE, "unfiltered-step-b", 30_000)
            .await?
            .ok_or("unsupported step was not claimable")?,
    ];
    assert_eq!(
        step_claims
            .iter()
            .map(|claim| claim.key.run_id)
            .collect::<std::collections::HashSet<_>>(),
        std::collections::HashSet::from([runs.0, runs.1])
    );

    let root = tempfile::tempdir()?;
    let workspaces = Workspaces::new(
        pool.to_owned(),
        MACHINE.into(),
        "version-workspaces".into(),
        root.path().to_owned(),
        None,
    )
    .await?;
    workspaces.heartbeat().await?;
    assert!(!workspaces.tick().await?);
    let scope_claims = [
        store::workspaces::claim(pool, SCOPE_QUEUE, MACHINE, "unfiltered-scope-a", 30_000)
            .await?
            .ok_or("legacy scope was not claimable")?,
        store::workspaces::claim(pool, SCOPE_QUEUE, MACHINE, "unfiltered-scope-b", 30_000)
            .await?
            .ok_or("unsupported scope was not claimable")?,
    ];
    assert_eq!(
        scope_claims
            .iter()
            .map(|claim| claim.run_id)
            .collect::<std::collections::HashSet<_>>(),
        std::collections::HashSet::from([runs.0, runs.1])
    );
    Ok(())
}
