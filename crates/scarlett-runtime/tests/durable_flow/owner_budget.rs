#![cfg(feature = "flow-engine")]

use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const MODEL_COST: i64 = 7;

type Test = Result<(), sqlx::Error>;

async fn driver(
    pool: &PgPool,
    run: Uuid,
    name: &str,
) -> Result<(Owner<StandardPolicy>, i16), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        name.to_owned(),
        format!("{name}-machine"),
        StandardPolicy {
            model_cost: MODEL_COST,
            approve_publish: false,
        },
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn concurrent_model_admissions_share_one_project_budget_across_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-budget-{}", Uuid::new_v4());
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, $2, 0)")
        .bind(&project)
        .bind(MODEL_COST)
        .execute(pool)
        .await?;
    let source = "nodes: {score: {step: model, config: {prompt: score}}}";
    let first_run = owner::start_yaml(pool, &project, "first", source, json!({})).await?;
    let second_run = owner::start_yaml(pool, &project, "second", source, json!({})).await?;
    let (mut first, shard) = driver(pool, first_run, "owner-budget-a").await?;
    first.tick().await?;
    let winner: Uuid = sqlx::query_scalar("SELECT run_id FROM flow.step WHERE queue='model'")
        .fetch_one(pool)
        .await?;
    assert!(winner == first_run || winner == second_run);
    let (first_run, second_run) = if winner == first_run {
        (first_run, second_run)
    } else {
        (second_run, first_run)
    };

    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&project)
            .fetch_one(pool)
            .await?,
        MODEL_COST
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1")
            .bind(first_run)
            .fetch_one(pool)
            .await?,
        1
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1")
            .bind(second_run)
            .fetch_one(pool)
            .await?,
        0
    );

    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, second_run, "owner-budget-b").await?;
    second.tick().await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&project)
            .fetch_one(pool)
            .await?,
        MODEL_COST
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM flow.step WHERE run_id = $1")
            .bind(second_run)
            .fetch_one(pool)
            .await?,
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT status FROM flow.run WHERE run_id = $1")
            .bind(second_run)
            .fetch_one(pool)
            .await?,
        "running"
    );
    Ok(())
}
