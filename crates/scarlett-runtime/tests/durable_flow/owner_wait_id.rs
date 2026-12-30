#![cfg(feature = "flow-engine")]

use scarlett_flow::{Event, ids::FiringId};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::types::StepKey,
};
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const PROJECT: &str = "owner-wait-id";
const PARALLEL: &str = r#"nodes:
  start:
    step: noop
    parallel: [left, right]
  left:
    step: ask
    config: {question: 'left'}
  right:
    step: ask
    config: {question: 'right'}
"#;
const SINGLE: &str = "nodes: {wait: {step: ask, config: {question: 'wait'}}}\n";
type Test = Result<(), Box<dyn std::error::Error>>;

async fn driver(
    pool: &PgPool,
    run: Uuid,
    name: &str,
) -> Result<Owner<StandardPolicy>, sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        name.to_owned(),
        "wait-id".into(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok(owner)
}

async fn wait_keys(pool: &PgPool, run: Uuid) -> Result<Vec<StepKey>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT execution, firing, attempt
         FROM flow.step
         WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'
         ORDER BY firing",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            Ok(StepKey {
                run_id: run,
                execution: row.try_get("execution")?,
                firing: row.try_get("firing")?,
                attempt: row.try_get("attempt")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()?)
}

async fn tick_until(
    owner: &mut Owner<StandardPolicy>,
    pool: &PgPool,
    run: Uuid,
    count: usize,
) -> Test {
    for _ in 0..16 {
        owner.tick().await?;
        if wait_keys(pool, run).await?.len() >= count {
            return Ok(());
        }
    }
    Err(format!("expected {count} queued asks").into())
}

fn delivery(key: StepKey, value: &str) -> Event {
    Event::Deliver {
        firing: FiringId::new(key.firing as u32),
        value: json!(value),
    }
}

#[tokio::test]
#[ignore]
async fn same_control_id_dedupes_across_parallel_asks_and_leaves_second_answerable() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "parallel", PARALLEL, json!({})).await?;
    let mut owner = driver(pool, run, "wait-id-parallel").await?;
    tick_until(&mut owner, pool, run, 2).await?;
    let keys = wait_keys(pool, run).await?;
    assert_eq!(keys.len(), 2);

    assert!(
        owner::control(
            pool,
            PROJECT,
            run,
            "same-request",
            &delivery(keys[0], "first")
        )
        .await?
    );
    assert!(
        !owner::control(
            pool,
            PROJECT,
            run,
            "same-request",
            &delivery(keys[1], "second")
        )
        .await?
    );
    assert!(owner::answer(pool, PROJECT, keys[1], json!("answer")).await?);
    assert!(!owner::answer(pool, PROJECT, keys[1], json!("duplicate")).await?);

    let external: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'external:control:0:same-request'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(external, 1);
    let first_body: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = 'external:control:0:same-request'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert!(matches!(
        serde_json::from_str::<Event>(&scarlett_runtime::flow::store::codec::unpack(&first_body)?)?,
        Event::Deliver { value, .. } if value == json!("first")
    ));
    let regular: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox
         WHERE run_id = $1 AND dedupe_key = $2",
    )
    .bind(run)
    .bind(format!(
        "step:{}:{}:{}",
        keys[1].execution, keys[1].firing, keys[1].attempt
    ))
    .fetch_one(pool)
    .await?;
    assert_eq!(regular, 1);
    owner.tick().await?;
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["outcomes"][1]["output"], "first");
    assert_eq!(report["outcomes"][2]["output"], "answer");
    Ok(())
}

#[tokio::test]
#[ignore]
async fn regular_answer_and_delivery_race_resolves_one_result() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "race", SINGLE, json!({})).await?;
    let mut owner = driver(pool, run, "wait-id-race").await?;
    tick_until(&mut owner, pool, run, 1).await?;
    let key = wait_keys(pool, run).await?.pop().ok_or("missing ask")?;
    let event = delivery(key, "delivery");
    let (answer, delivered) = tokio::join!(
        owner::answer(pool, PROJECT, key, json!("answer")),
        owner::control(pool, PROJECT, run, "race-request", &event),
    );
    assert_eq!(answer? as u8 + delivered? as u8, 1);

    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT dedupe_key FROM flow.inbox
         WHERE run_id = $1 AND (dedupe_key = $2 OR dedupe_key = $3)
         ORDER BY inbox_id",
    )
    .bind(run)
    .bind(format!(
        "step:{}:{}:{}",
        key.execution, key.firing, key.attempt
    ))
    .bind(format!("external:control:{}:race-request", key.execution))
    .fetch_all(pool)
    .await?;
    assert_eq!(rows.len(), 1);
    owner.tick().await?;
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success", "{report}");
    let expected = if rows[0].starts_with("step:") {
        "answer"
    } else {
        "delivery"
    };
    assert_eq!(report["outcomes"][0]["output"], expected);
    Ok(())
}
