use scarlett_flow::{Event, ids::FiringId};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::projects,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "typed-inputs";
const CANARY: &str = "synthetic-input-canary";
const SOURCE: &str = r#"inputs:
  count: {type: integer, min: 1, max: 10}
  label: {type: string, default: item, max_length: 8}
  mode: {type: string, allowed: [fast, slow], required: false}
finish: receive
nodes:
  prompt:
    step: ask
    config: {question: 'Which?'}
    next: receive
  receive:
    step: noop
    config:
      total: '${{ params.count * 2 }}'
      label: '${{ params.label }}'
      answer: '${{ inputs }}'
"#;

type Test = Result<(), Box<dyn std::error::Error>>;

async fn counts(pool: &PgPool) -> Result<(i64, i64, i64, i64), sqlx::Error> {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM flow.graph), (SELECT count(*) FROM flow.run),
                (SELECT count(*) FROM flow.inbox), (SELECT count(*) FROM flow.record)",
    )
    .fetch_one(pool)
    .await
}

async fn claimed(pool: &PgPool, run: Uuid, name: &str) -> Result<(Owner<StandardPolicy>, i16), sqlx::Error> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(pool.to_owned(), name.into(), "scheduler".into(), StandardPolicy::default());
    assert!(owner.claim(shard).await?);
    Ok((owner, shard))
}

async fn start(pool: &PgPool, key: &str, inputs: Value) -> Result<Uuid, sqlx::Error> {
    owner::start_yaml(pool, PROJECT, key, SOURCE, json!({"inputs": inputs})).await
}

fn protocol(result: Result<Uuid, sqlx::Error>) -> String {
    match result {
        Err(sqlx::Error::Protocol(message)) => message.to_string(),
        other => panic!("expected a protocol error, got {other:?}"),
    }
}

#[tokio::test]
async fn pinned_inputs_survive_owner_replacement_and_drive_the_steps() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = start(pool, "first", json!({"count": 4})).await?;
    let (mut first, shard) = claimed(pool, run, "before").await?;
    first.tick().await?;
    super::expire(pool, shard).await?;
    let (mut second, _) = claimed(pool, run, "after").await?;
    let event = Event::Deliver { firing: FiringId::new(1), value: json!("go") };
    assert!(owner::control(pool, PROJECT, run, "choose", &event).await?);
    for _ in 0..4 {
        second.tick().await?;
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["outcomes"][1]["node"], "receive");
    assert_eq!(
        report["outcomes"][1]["output"],
        json!({"total": 8, "label": "item", "answer": ["go"]})
    );
    let log = projects::records(pool, PROJECT, run, 0, -1, 100).await?;
    let started = log.iter().find_map(|r| match serde_json::from_str::<Event>(&r.body) {
        Ok(Event::Started { context, .. } | Event::StartedUnder { context, .. }) => Some(context),
        _ => None,
    });
    let context = started.ok_or("missing Started record")?;
    assert_eq!(
        *context,
        json!({"params": {"count": 4, "label": "item"}, "env": {}})
    );
    Ok(())
}

#[tokio::test]
async fn same_key_is_idempotent_for_equal_inputs_and_conflicts_otherwise() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = start(pool, "key", json!({"count": 3})).await?;
    assert_eq!(start(pool, "key", json!({"count": 3})).await?, run);
    assert_eq!(start(pool, "key", json!({"count": 3, "label": "item"})).await?, run);
    assert_eq!(protocol(start(pool, "key", json!({"count": 4})).await), "start conflict");
    assert_eq!(protocol(start(pool, "key", json!({"count": 3, "label": "other"})).await), "start conflict");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run").fetch_one(pool).await?;
    assert_eq!(rows, 1);
    let other = start(pool, "key-two", json!({"count": 4})).await?;
    assert_ne!(other, run);
    Ok(())
}

#[tokio::test]
async fn invalid_inputs_are_rejected_before_anything_is_written_and_never_echoed() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let before = counts(pool).await?;
    let cases = [
        (json!({}), "missing input count"),
        (json!({"count": 1, "other": CANARY}), "unknown input other"),
        (json!({"count": CANARY}), "input count must be a integer"),
        (json!({"count": 1.5}), "input count must be a integer"),
        (json!({"count": 0}), "input count is below min"),
        (json!({"count": 11}), "input count is above max"),
        (json!({"count": 1, "label": CANARY}), "input label is longer than max_length"),
        (json!({"count": 1, "mode": CANARY}), "input mode is not one of the allowed values"),
        (json!(CANARY), "inputs must be an object"),
    ];
    for (inputs, expected) in cases {
        let message = protocol(start(pool, "bad", inputs).await);
        assert_eq!(message, expected);
        assert!(!message.contains(CANARY));
    }
    assert_eq!(counts(pool).await?, before);
    let edges = [json!({"count": 1, "label": "12345678"}), json!({"count": 10, "mode": "slow"})];
    for (index, inputs) in edges.into_iter().enumerate() {
        start(pool, &format!("edge-{index}"), inputs).await?;
    }
    Ok(())
}
