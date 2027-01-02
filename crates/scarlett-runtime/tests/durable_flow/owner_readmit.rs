use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::results,
    store::{projects, steps, types::StepKey},
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const MACHINE: &str = "readmit-machine";
const COST: i64 = 3;
const SOURCE_HEAD: &str = "entry: each\nfinish: joined\nnodes:\n  each:\n    step: model\n    config: {prompt: go}\n    for_each: {items: \"${{ params.items }}\", parallel: true, max_parallel: ";
const SOURCE_TAIL: &str = ", until: joined}\n    next: joined\n  joined:\n    step: noop\n";

type Test = Result<(), Box<dyn std::error::Error>>;

fn source(width: usize) -> String {
    format!("{SOURCE_HEAD}{width}{SOURCE_TAIL}")
}

async fn start(
    pool: &PgPool,
    project: &str,
    width: usize,
    ceiling: i64,
    name: &str,
) -> Result<(Owner<StandardPolicy>, Uuid, i16), Box<dyn std::error::Error>> {
    owner::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, $2) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .bind(ceiling)
        .execute(pool)
        .await?;
    let items: Vec<usize> = (0..width).collect();
    let run = owner::start_yaml(
        pool,
        project,
        "models",
        &source(width),
        json!({"params": {"items": items}}),
    )
    .await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    Ok((driver(pool, shard, name).await?, run, shard))
}

async fn driver(pool: &PgPool, shard: i16, name: &str) -> Result<Owner<StandardPolicy>, sqlx::Error> {
    let mut owner = Owner::new(
        pool.to_owned(),
        name.to_owned(),
        MACHINE.to_owned(),
        StandardPolicy {
            model_cost: COST,
            approve_publish: false,
        },
    );
    assert!(owner.claim(shard).await?);
    Ok(owner)
}

async fn active(pool: &PgPool, run: Uuid) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id = $1 AND state IN ('queued', 'running')",
    )
    .bind(run)
    .fetch_one(pool)
    .await
}

async fn balance(pool: &PgPool, project: &str) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as("SELECT reserved, spent FROM flow.budget WHERE project_id = $1")
        .bind(project)
        .fetch_one(pool)
        .await
}

async fn complete_one(pool: &PgPool) -> Result<bool, Box<dyn std::error::Error>> {
    let Some(claim) = steps::claim(pool, "model", MACHINE, "readmit-worker", 30_000).await? else {
        return Ok(false);
    };
    sqlx::query("INSERT INTO flow.model_receipt (run_id, execution, firing, attempt, cost_microusd) VALUES ($1, $2, $3, $4, $5)")
        .bind(claim.key.run_id)
        .bind(claim.key.execution)
        .bind(claim.key.firing)
        .bind(claim.key.attempt)
        .bind(COST)
        .execute(pool)
        .await?;
    let body = results::finish(claim.key, Outcome::new(Status::Success, json!("done")))?;
    assert!(steps::complete(pool, &claim, &body).await?);
    Ok(true)
}

#[tokio::test]
async fn model_steps_beyond_the_running_limit_all_finish() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("readmit-wide-{}", Uuid::new_v4());
    let (mut driver, run, _) = start(pool, &project, 1_001, 1_001 * COST, "wide-owner").await?;
    let mut finished = 0usize;
    for _ in 0..6_000 {
        driver.tick().await?;
        assert!(active(pool, run).await? <= 1_000);
        if projects::status(pool, &project, run).await?.as_deref() == Some("success") {
            break;
        }
        if complete_one(pool).await? {
            finished += 1;
        }
    }
    assert_eq!(finished, 1_001);
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("success"),
        "{}",
        owner::inspect(pool, &project, run).await?
    );
    assert_eq!(committed(pool, &project).await?, 1_001 * COST);
    Ok(())
}

#[tokio::test]
async fn budget_deferred_steps_reserve_once_and_replay_identically() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let project = format!("readmit-budget-{}", Uuid::new_v4());
    let (mut first, run, shard) = start(pool, &project, 5, 3 * COST, "budget-a").await?;
    for _ in 0..4 {
        first.tick().await?;
    }
    assert_eq!(committed(pool, &project).await?, 3 * COST);
    for _ in 0..3 {
        assert!(complete_one(pool).await?);
        for _ in 0..3 {
            first.tick().await?;
        }
        assert_eq!(committed(pool, &project).await?, 3 * COST);
    }
    let before = owner::inspect(pool, &project, run).await?;
    drop(first);
    super::expire(pool, shard).await?;
    let mut second = driver(pool, shard, "budget-b").await?;
    for _ in 0..3 {
        second.tick().await?;
    }
    assert_eq!(owner::inspect(pool, &project, run).await?, before);
    assert_eq!(committed(pool, &project).await?, 3 * COST);
    assert_eq!(active(pool, run).await?, 0);

    sqlx::query("UPDATE flow.budget SET ceiling = $2 WHERE project_id = $1")
        .bind(&project)
        .bind(5 * COST)
        .execute(pool)
        .await?;
    let waiting: Vec<i64> = before["active"]
        .as_array()
        .map(|active| {
            active
                .iter()
                .filter(|step| step["phase"] == "admission")
                .filter_map(|step| step["firing"].as_i64())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(waiting.len(), 2);
    for firing in waiting {
        let key = StepKey {
            run_id: run,
            execution: 0,
            firing,
            attempt: 1,
        };
        assert!(owner::recheck(pool, &project, key, &format!("funded-{firing}")).await?);
    }
    for _ in 0..40 {
        second.tick().await?;
        complete_one(pool).await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("success") {
            break;
        }
    }
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("success"),
        "{}",
        owner::inspect(pool, &project, run).await?
    );
    assert_eq!(committed(pool, &project).await?, 5 * COST);
    Ok(())
}

async fn committed(pool: &PgPool, project: &str) -> Result<i64, sqlx::Error> {
    let (reserved, spent) = balance(pool, project).await?;
    Ok(reserved + spent)
}
