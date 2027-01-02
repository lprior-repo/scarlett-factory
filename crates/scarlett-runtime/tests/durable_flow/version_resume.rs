use scarlett_flow::{Event, ids::FiringId};
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::codec;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "version-resume";
const SOURCE: &str = r#"finish: receive
nodes:
  prompt:
    step: ask
    config: {question: 'Which?'}
    next: receive
  receive:
    step: noop
    config:
      copy: '${{ input }}'
"#;

type Test = Result<(), Box<dyn std::error::Error>>;

async fn shard_of(pool: &PgPool, run: Uuid) -> Result<i16, sqlx::Error> {
    sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn owner_for(pool: &PgPool, run: Uuid, name: &str) -> Result<Owner<StandardPolicy>, Box<dyn std::error::Error>> {
    let mut owner = Owner::new(
        pool.to_owned(),
        name.into(),
        "scheduler".into(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard_of(pool, run).await?).await?);
    Ok(owner)
}

async fn as_stored_before_rules_versions(pool: &PgPool, run: Uuid) -> Result<(), Box<dyn std::error::Error>> {
    let body: Vec<u8> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'start'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    let event: Event = serde_json::from_str(&codec::unpack(&body)?)?;
    let Event::StartedUnder {
        context,
        entry,
        execution,
        max_executions,
        ..
    } = event
    else {
        return Err("the new binary did not write StartedUnder".into());
    };
    let event = Event::Started {
        context,
        entry,
        execution,
        max_executions,
    };
    let event = serde_json::to_string(&event)?;
    sqlx::query("UPDATE flow.inbox SET body = $2 WHERE run_id = $1 AND dedupe_key = 'start'")
        .bind(run)
        .bind(codec::pack(&event)?)
        .execute(pool)
        .await?;
    Ok(())
}

async fn answer_null_after_restart(pool: &PgPool, run: Uuid) -> Result<Value, Box<dyn std::error::Error>> {
    let mut first = owner_for(pool, run, "before-restart").await?;
    first.tick().await?;
    drop(first);
    crate::expire(pool, shard_of(pool, run).await?).await?;
    let mut second = owner_for(pool, run, "after-restart").await?;
    let event = Event::Deliver {
        firing: FiringId::new(1),
        value: Value::Null,
    };
    assert!(owner::control(pool, PROJECT, run, "answer", &event).await?);
    for _ in 0..6 {
        second.tick().await?;
    }
    Ok(owner::inspect(pool, PROJECT, run).await?)
}

#[tokio::test]
async fn a_run_stored_before_rules_versions_finishes_under_the_original_rules_after_a_restart() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "old", SOURCE, json!({"input": "RUN"})).await?;
    as_stored_before_rules_versions(pool, run).await?;
    let report = answer_null_after_restart(pool, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["errors"], json!([]));
    assert_eq!(report["outcomes"][1]["node"], "receive");
    assert_eq!(report["outcomes"][1]["output"]["copy"], "RUN");
    Ok(())
}

#[tokio::test]
async fn a_run_started_by_the_new_binary_keeps_a_null_answer_null_across_the_same_restart() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, "new", SOURCE, json!({"input": "RUN"})).await?;
    let report = answer_null_after_restart(pool, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["outcomes"][1]["output"]["copy"], Value::Null);
    Ok(())
}
