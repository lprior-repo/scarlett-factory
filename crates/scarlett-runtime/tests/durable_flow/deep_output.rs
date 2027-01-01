use scarlett_flow::{Event, ids::FiringId};
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "deep-output";
const SOURCE: &str = r#"finish: receive
nodes:
  prompt:
    step: ask
    config: {question: 'Which?'}
    next: receive
  receive:
    step: noop
    config:
      copy: '${{ nodes.prompt }}'
"#;

type Test = Result<(), Box<dyn std::error::Error>>;

fn nested(levels: usize) -> Value {
    let mut value = Value::Null;
    for _ in 0..levels {
        value = Value::Array(vec![value]);
    }
    value
}

async fn claimed(
    pool: &PgPool,
    run: Uuid,
) -> Result<Owner<StandardPolicy>, Box<dyn std::error::Error>> {
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        "deep".into(),
        "scheduler".into(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok(owner)
}

async fn drive(
    key: &str,
    answer: Value,
) -> Result<(serde_json::Value, bool), Box<dyn std::error::Error>> {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(pool, PROJECT, key, SOURCE, json!({})).await?;
    let mut owner = claimed(pool, run).await?;
    owner.tick().await?;
    let event = Event::Deliver {
        firing: FiringId::new(1),
        value: answer,
    };
    assert!(owner::control(pool, PROJECT, run, "choose", &event).await?);
    for _ in 0..6 {
        owner.tick().await?;
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    let alive = owner.tick().await.is_ok();
    Ok((report, alive))
}

#[tokio::test]
async fn output_one_below_the_depth_limit_renders_and_the_run_succeeds() -> Test {
    let (report, alive) = drive("below", nested(62)).await?;
    assert!(alive);
    assert_eq!(report["status"], "success");
    assert_eq!(report["outcomes"][1]["node"], "receive");
    let copy = &report["outcomes"][1]["output"]["copy"];
    assert_eq!(copy["output"], nested(62));
    assert_eq!(copy["output"], report["outcomes"][0]["output"]);
    Ok(())
}

#[tokio::test]
async fn output_at_the_depth_limit_fails_the_run_with_the_owner_alive() -> Test {
    let (report, alive) = drive("limit", nested(64)).await?;
    assert!(alive);
    assert_eq!(report["status"], "failed");
    assert_eq!(report["errors"], json!(["evaluation"]));
    assert_eq!(report["outcomes"][1]["node"], "receive");
    assert_eq!(report["outcomes"][1]["status"], "failure");
    assert_eq!(report["result"], Value::Null);
    Ok(())
}
