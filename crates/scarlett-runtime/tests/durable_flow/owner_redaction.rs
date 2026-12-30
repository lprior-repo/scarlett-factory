#![cfg(feature = "flow-engine")]

use scarlett_flow::{Event, ids::FiringId};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::results,
    store::{projects, types::StepKey},
};
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const PROJECT: &str = "owner-redaction";
const CANARY: &str = "synthetic-unsafe-redaction-canary";
type Test = Result<(), Box<dyn std::error::Error>>;

type Driver = Owner<StandardPolicy>;

async fn driver(pool: &PgPool, run: Uuid) -> Result<Driver, sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        Uuid::new_v4().to_string(),
        "owner-redaction-machine".into(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok(owner)
}

async fn wait_key(pool: &PgPool, run: Uuid) -> Result<StepKey, sqlx::Error> {
    let row = sqlx::query(
        "SELECT execution, firing, attempt FROM flow.step
         WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'
         ORDER BY firing LIMIT 1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    Ok(StepKey {
        run_id: run,
        execution: row.try_get("execution")?,
        firing: row.try_get("firing")?,
        attempt: row.try_get("attempt")?,
    })
}

fn unsafe_value() -> Value {
    json!({"password": CANARY})
}

fn deliver(value: Value) -> Event {
    Event::Deliver {
        firing: FiringId::new(1),
        value,
    }
}

async fn assert_redacted(pool: &PgPool, project: &str, run: Uuid) -> Test {
    let bodies: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT body FROM flow.inbox WHERE run_id = $1 ORDER BY inbox_id")
            .bind(run)
            .fetch_all(pool)
            .await?;
    assert!(
        bodies
            .iter()
            .map(|body| super::unpack(body))
            .all(|body| !body.contains(CANARY))
    );

    let records = projects::records(pool, project, run, 0, -1, 100).await?;
    assert!(records.iter().all(|record| !record.body.contains(CANARY)));

    let report = owner::inspect(pool, project, run).await?;
    assert!(!report.to_string().contains(CANARY));
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn unsafe_answer_and_delivery_are_redacted_from_pending_and_applied_outputs() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("{PROJECT}-{}", Uuid::new_v4());
    let source =
        "nodes: {ask: {step: ask, config: {question: Ready}, next: done}, done: {step: noop}}\n";
    let run = owner::start_yaml(pool, &project, "redaction", source, json!({})).await?;
    let mut owner = driver(pool, run).await?;
    owner.tick().await?;
    let key = wait_key(pool, run).await?;
    let unsafe_value = unsafe_value();
    assert!(!results::safe(&unsafe_value));

    assert!(
        owner::answer(pool, &project, key, unsafe_value.to_owned())
            .await
            .is_err()
    );
    assert!(
        owner::control(
            pool,
            &project,
            run,
            "unsafe-delivery",
            &deliver(unsafe_value)
        )
        .await
        .is_err()
    );
    assert_redacted(pool, &project, run).await?;

    assert!(owner::answer(pool, &project, key, json!("safe-answer")).await?);
    for _ in 0..8 {
        owner.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("success") {
            break;
        }
    }
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("success")
    );
    assert_redacted(pool, &project, run).await?;
    assert!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NOT NULL",
        )
        .bind(run)
        .fetch_one(pool)
        .await?
            > 0
    );
    Ok(())
}
