use scarlett_flow::{Event, engine::Target, ids::FiringId, limits::MAX_PAYLOAD_BYTES};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    store::{projects, types::StepKey},
};
use serde_json::{Value, json};
use sqlx::PgPool;

const PROJECT: &str = "delivery";
const OTHER: &str = "other-project";
const SOURCE: &str = r#"finish: receive
nodes:
  prompt:
    step: ask
    config: {question: 'Which option?'}
    next: receive
  receive:
    step: noop
    config: {received: '${{ inputs }}'}
"#;
const CANARY: &str = "synthetic-delivery-canary";

type Test = Result<(), Box<dyn std::error::Error>>;

async fn waiting(pool: &PgPool) -> Result<(Owner<StandardPolicy>, StepKey), sqlx::Error> {
    owner::install(pool).await?;
    let run_id = owner::start_yaml(pool, PROJECT, "prompt", SOURCE, json!({})).await?;
    let shard = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run_id)
        .fetch_one(pool)
        .await?;
    let mut driver = Owner::new(
        pool.to_owned(),
        "delivery-owner".into(),
        "scheduler".into(),
        StandardPolicy::default(),
    );
    assert!(driver.claim(shard).await?);
    driver.tick().await?;
    let key = StepKey {
        run_id,
        execution: 0,
        firing: 1,
        attempt: 1,
    };
    assert_waiting(pool, key).await?;
    Ok((driver, key))
}

async fn assert_waiting(pool: &PgPool, key: StepKey) -> Result<(), sqlx::Error> {
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.step WHERE run_id = $1 AND execution = $2
            AND firing = $3 AND attempt = $4 AND queue = 'wait' AND state = 'queued')
         AND NOT EXISTS (SELECT 1 FROM flow.inbox WHERE run_id = $1 AND applied_at IS NULL)",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .fetch_one(pool)
    .await?;
    assert!(pending);
    Ok(())
}

fn deliver(value: Value) -> Event {
    Event::Deliver {
        firing: FiringId::new(1),
        value,
    }
}

#[tokio::test]
#[ignore]
async fn delivery_is_project_scoped_and_reaches_the_next_step_once() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (mut driver, key) = waiting(pool).await?;
    let run = key.run_id;
    let request = "choose";
    let other = deliver(json!("wrong"));
    assert!(!owner::control(pool, OTHER, run, request, &other).await?);
    assert!(!owner::answer(pool, OTHER, key, json!("foreign")).await?);
    assert_waiting(pool, key).await?;

    let value = json!({"selection": [3, 7], "confirmed": true});
    let event = deliver(value.to_owned());
    assert!(owner::control(pool, PROJECT, run, request, &event).await?);
    assert!(!owner::control(pool, PROJECT, run, request, &event).await?);
    assert!(!owner::control(pool, PROJECT, run, "different", &other).await?);
    assert!(!owner::answer(pool, PROJECT, key, json!("late")).await?);
    for _ in 0..4 {
        driver.tick().await?;
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["errors"], json!([]));
    assert_eq!(report["outcomes"][0]["output"], value);
    assert_eq!(report["outcomes"][1]["node"], "receive");
    assert_eq!(
        report["outcomes"][1]["output"],
        json!({"received": [value]})
    );
    assert!(
        projects::records(pool, OTHER, run, 0, -1, 100)
            .await?
            .is_empty()
    );
    let log = projects::records(pool, PROJECT, run, 0, -1, 100).await?;
    let mut deliveries = Vec::new();
    let mut starts = Vec::new();
    let mut finishes = Vec::new();
    for record in log.iter().filter(|record| record.origin == "host") {
        match serde_json::from_str::<Event>(&record.body)? {
            delivered @ Event::Deliver { .. } => deliveries.push(delivered),
            Event::StepStarted { firing, attempt } => starts.push((firing.get(), attempt)),
            Event::Finished {
                firing, attempt, ..
            } => finishes.push((firing.get(), attempt)),
            _ => {}
        }
    }
    assert_eq!(deliveries, [event]);
    assert_eq!(starts, [(1, 1), (2, 1)]);
    assert_eq!(finishes, starts);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn external_control_dedupes_without_colliding_with_the_start_message() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (mut driver, key) = waiting(pool).await?;
    let run = key.run_id;
    let stop = Event::Kill(Target::Root);
    assert!(owner::control(pool, PROJECT, run, "start", &stop).await?);
    assert!(!owner::control(pool, PROJECT, run, "start", &stop).await?);
    for _ in 0..4 {
        driver.tick().await?;
    }
    assert_eq!(
        projects::status(pool, PROJECT, run).await?.as_deref(),
        Some("cancelled")
    );
    let log = projects::records(pool, PROJECT, run, 0, -1, 100).await?;
    let body = serde_json::to_string(&stop)?;
    assert_eq!(
        log.iter()
            .filter(|r| r.origin == "host" && r.body == body)
            .count(),
        1
    );
    Ok(())
}

fn unsafe_values() -> [Value; 3] {
    let half = "x".repeat(MAX_PAYLOAD_BYTES / 2);
    [
        json!({"profile": [{"password": CANARY}]}),
        json!({"note": format!("Bearer {CANARY}")}),
        json!({"first": half, "second": half, "marker": CANARY}),
    ]
}

fn assert_rejected<T>(result: Result<T, sqlx::Error>) {
    let Err(sqlx::Error::Protocol(message)) = result else {
        panic!("expected an input validation error");
    };
    assert!(!message.contains(CANARY));
}

#[tokio::test]
#[ignore]
async fn unsafe_config_and_context_leave_no_graph_run_inbox_or_history() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    for value in unsafe_values() {
        let source = format!("nodes:\n  echo:\n    step: noop\n    config: {value}\n");
        assert_rejected(owner::start_yaml(pool, PROJECT, "config", &source, json!({})).await);
        assert_rejected(owner::start_yaml(pool, PROJECT, "context", SOURCE, value).await);
    }
    let rows: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM flow.graph), (SELECT count(*) FROM flow.run),
                (SELECT count(*) FROM flow.inbox), (SELECT count(*) FROM flow.record)",
    )
    .fetch_one(pool)
    .await?;
    assert_eq!(rows, (0, 0, 0, 0));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn rejected_answers_do_not_consume_the_wait_or_enter_the_log() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let (mut driver, key) = waiting(pool).await?;
    let run = key.run_id;
    let before = projects::records(pool, PROJECT, run, 0, -1, 100).await?;
    for value in unsafe_values() {
        assert_rejected(owner::answer(pool, PROJECT, key, value.to_owned()).await);
        assert_rejected(owner::control(pool, PROJECT, run, "choose", &deliver(value)).await);
    }
    assert_waiting(pool, key).await?;
    driver.tick().await?;
    assert_eq!(
        projects::records(pool, PROJECT, run, 0, -1, 100).await?,
        before
    );
    assert!(owner::control(pool, PROJECT, run, "choose", &deliver(json!("safe"))).await?);
    for _ in 0..4 {
        driver.tick().await?;
    }
    assert_eq!(
        projects::status(pool, PROJECT, run).await?.as_deref(),
        Some("success")
    );
    let log = projects::records(pool, PROJECT, run, 0, -1, 100).await?;
    assert!(log.iter().all(|record| !record.body.contains(CANARY)));
    Ok(())
}
