#![cfg(feature = "flow-engine")]

use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::workspace::Workspaces,
};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const PRICE: i64 = 19;
type Test = Result<(), Box<dyn std::error::Error>>;
type Driver = Owner<StandardPolicy>;

async fn driver(pool: &PgPool, run: Uuid, name: &str) -> Result<(Driver, i16), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        name.to_owned(),
        format!("{name}-machine"),
        StandardPolicy {
            model_cost: PRICE,
            ..StandardPolicy::default()
        },
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

#[tokio::test]
#[ignore]
async fn paid_scope_acquire_survives_owner_takeover_with_one_machine_pin_and_reservation() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-paid-acquire-{}", Uuid::new_v4());
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, $2, 0)")
        .bind(&project)
        .bind(PRICE)
        .execute(pool)
        .await?;
    let source = r#"scopes: [shared]
nodes:
  start:
    step: noop
    parallel: [process, model]
  process:
    run: 'exit 0'
    scope: shared
  model:
    step: model
    config: {prompt: answer}
    scope: shared
"#;
    let run = owner::start_yaml(pool, &project, "shared", source, json!({})).await?;
    let (mut first, shard) = driver(pool, run, "owner-paid-acquire-a").await?;
    first.tick().await?;
    first.tick().await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.scope WHERE run_id = $1 AND state = 'acquiring'"
        )
        .bind(run)
        .fetch_one(pool)
        .await?,
        1
    );

    super::expire(pool, shard).await?;
    let (mut replacement, _) = driver(pool, run, "owner-paid-acquire-b").await?;
    let root = tempfile::tempdir()?;
    let spaces = Workspaces::new(
        pool.to_owned(),
        "owner-paid-acquire-b-machine".into(),
        "owner-paid-acquire-spaces".into(),
        root.path().to_owned(),
        None,
    )
    .await?;
    spaces.heartbeat().await?;
    replacement.tick().await?;
    assert!(spaces.tick().await?);
    replacement.tick().await?;

    let steps: Vec<(String, String)> = sqlx::query_as(
        "SELECT queue, machine FROM flow.step WHERE run_id = $1 AND queue IN ('model', 'sandbox') ORDER BY queue",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(
        steps,
        vec![
            ("model".into(), "owner-paid-acquire-b-machine".into()),
            ("sandbox".into(), "owner-paid-acquire-b-machine".into())
        ]
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT reserved FROM flow.budget WHERE project_id = $1")
            .bind(&project)
            .fetch_one(pool)
            .await?,
        PRICE
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.record WHERE run_id = $1 AND reserved_microusd > 0"
        )
        .bind(run)
        .fetch_one(pool)
        .await?,
        1
    );
    Ok(())
}
