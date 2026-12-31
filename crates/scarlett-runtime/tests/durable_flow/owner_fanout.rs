use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::{projects, types::StepKey},
};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const PROJECT: &str = "owner-fanout";
const SOURCE: &str = r#"entry: each
finish: joined
nodes:
  each:
    step: noop
    for_each: {items: "${{ params.items }}", parallel: true, max_parallel: 2, until: joined}
    next: ask
  ask:
    step: ask
    config: {question: "${{ item }}"}
    next: joined
  joined:
    step: noop
    config: {received: "${{ inputs }}"}
"#;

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
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

async fn waiting(pool: &PgPool, run: Uuid) -> Result<Vec<StepKey>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT execution, firing, attempt
         FROM flow.step
         WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'
         ORDER BY firing",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(StepKey {
                run_id: run,
                execution: row.try_get("execution")?,
                firing: row.try_get("firing")?,
                attempt: row.try_get("attempt")?,
            })
        })
        .collect()
}

async fn drive(owner: &mut Driver, pool: &PgPool, project: &str, run: Uuid) -> Test {
    for _ in 0..16 {
        owner.tick().await?;
        if projects::status(pool, project, run).await?.as_deref() == Some("success") {
            return Ok(());
        }
    }
    Err(format!(
        "run did not finish: {}",
        owner::inspect(pool, project, run).await?
    )
    .into())
}

#[tokio::test]
#[ignore]
async fn fanout_asks_survive_owner_restart_reverse_answers_and_join_once() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-{}", Uuid::new_v4());
    let run = owner::start_yaml(
        pool,
        &project,
        "fanout",
        SOURCE,
        json!({"params": {"items": ["red", "blue", "green"]}}),
    )
    .await?;

    let (mut first, shard) = driver(pool, run, "fanout-owner-a").await?;
    for _ in 0..8 {
        first.tick().await?;
        if waiting(pool, run).await?.len() == 2 {
            break;
        }
    }
    let initial = waiting(pool, run).await?;
    assert_eq!(initial.len(), 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'",
        )
        .bind(run)
        .fetch_one(pool)
        .await?,
        2
    );

    super::expire(pool, shard).await?;
    let (mut second, _) = driver(pool, run, "fanout-owner-b").await?;
    assert!(owner::answer(pool, &project, initial[1], json!("blue")).await?);
    assert!(!owner::answer(pool, &project, initial[1], json!("blue-again")).await?);
    for _ in 0..8 {
        second.tick().await?;
        if waiting(pool, run).await?.len() == 2 {
            break;
        }
    }
    let after_release = waiting(pool, run).await?;
    assert_eq!(after_release.len(), 2);
    let parked = after_release
        .iter()
        .find(|key| **key != initial[0])
        .copied()
        .ok_or("parked copy was not admitted after the first answer")?;
    assert_ne!(parked, initial[1]);

    assert!(owner::answer(pool, &project, initial[0], json!("red")).await?);
    assert!(!owner::answer(pool, &project, initial[0], json!("red-again")).await?);
    assert!(owner::answer(pool, &project, parked, json!("green")).await?);
    assert!(!owner::answer(pool, &project, parked, json!("green-again")).await?);
    drive(&mut second, pool, &project, run).await?;

    let report = owner::inspect(pool, &project, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["outcomes"].as_array().map(Vec::len), Some(7));
    assert_eq!(
        report["outcomes"]
            .as_array()
            .and_then(|outcomes| outcomes.last())
            .and_then(|outcome| outcome.get("node")),
        Some(&json!("joined")),
    );
    assert_eq!(
        report["outcomes"]
            .as_array()
            .and_then(|outcomes| outcomes.last())
            .and_then(|outcome| outcome.get("output")),
        Some(&json!({"received": [
            {"index":0, "value":"red"},
            {"index":1, "value":"blue"},
            {"index":2, "value":"green"}
        ]})),
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue = 'wait' AND state = 'done'",
        )
        .bind(run)
        .fetch_one(pool)
        .await?,
        3
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'step:%' AND applied_at IS NOT NULL",
        )
        .bind(run)
        .fetch_one(pool)
        .await?,
        3
    );
    Ok(())
}
