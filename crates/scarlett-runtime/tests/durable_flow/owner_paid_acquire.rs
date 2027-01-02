use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::workspace::{Capabilities, Workspaces},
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
async fn recheck_waits_for_shared_workspace_before_charging_the_project() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = "delayed";
    let run = owner::start_yaml(pool, project, "fund", "nodes: {agent: {step: model, config: {prompt: answer}, next: verify}, verify: {run: 'exit 0'}}", json!({})).await?;
    let (mut first, shard) = driver(pool, run, "delayed-a").await?;
    first.tick().await?;
    sqlx::query("INSERT INTO flow.budget(project_id,ceiling) VALUES ($1,$2) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(project)
        .bind(PRICE)
        .execute(pool)
        .await?;
    let key = scarlett_runtime::flow::store::types::StepKey {
        run_id: run,
        execution: 0,
        firing: 1,
        attempt: 1,
    };
    assert!(owner::recheck(pool, project, key, "funded").await?);
    first.tick().await?;
    let reserved: i64 = sqlx::query_scalar("SELECT reserved FROM flow.budget WHERE project_id=$1")
        .bind(project)
        .fetch_one(pool)
        .await?;
    assert_eq!(reserved, 0);
    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run, "delayed-b").await?;
    let root = tempfile::tempdir()?;
    let spaces = Workspaces::new(
        pool.to_owned(),
        "pin".into(),
        "pin-owner".into(),
        root.path().to_owned(),
        None,
    )
    .await?;
    spaces.heartbeat().await?;
    assert!(!spaces.tick().await?);
    let spaces = spaces.with_capabilities(Capabilities {
        model: true,
        judge: false,
    });
    assert!(spaces.tick().await?);
    second.tick().await?;
    let result: (String,i64) = sqlx::query_as("SELECT s.machine,b.reserved FROM flow.step s JOIN flow.run r USING(run_id) JOIN flow.budget b USING(project_id) WHERE s.run_id=$1 AND s.queue='model'")
        .bind(run).fetch_one(pool).await?;
    assert_eq!(result, ("pin".into(), PRICE));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn paid_scope_acquire_survives_owner_takeover_with_one_machine_pin_and_reservation() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("owner-paid-acquire-{}", Uuid::new_v4());
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling, reserved) VALUES ($1, $2, 0) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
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
    next: review
  review:
    step: judge
    config: {commit: '0123456789abcdef0123456789abcdef01234567'}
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
    let spaces = spaces.with_capabilities(Capabilities {
        model: true,
        judge: false,
    });
    assert!(!spaces.tick().await?);
    let spaces = spaces.with_capabilities(Capabilities {
        model: false,
        judge: true,
    });
    assert!(!spaces.tick().await?);
    let spaces = spaces.with_capabilities(Capabilities {
        model: true,
        judge: true,
    });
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
