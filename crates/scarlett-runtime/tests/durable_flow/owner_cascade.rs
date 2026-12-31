use scarlett_flow::{Event, engine::Target};
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::projects;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "owner-cascade";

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
        "cascade".into(),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    Ok(owner)
}

fn nested_wait() -> String {
    let mut source = "nodes: {wait: {step: ask, config: {question: 'Ready?'}}}\n".to_owned();
    for _ in 0..3 {
        source = format!(
            "nodes:\n  child:\n    step: workflow\n    config:\n      workflow: |\n{}",
            source
                .lines()
                .map(|line| format!("        {line}\n"))
                .collect::<String>()
        );
    }
    source
}

async fn descendants(pool: &PgPool, run: Uuid) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    sqlx::query_as(
        "WITH RECURSIVE tree AS (
            SELECT run_id, status FROM flow.run WHERE run_id = $1
            UNION ALL
            SELECT child.run_id, child.status
            FROM flow.run child JOIN tree parent ON child.parent_run = parent.run_id
        )
        SELECT run_id, status FROM tree ORDER BY run_id",
    )
    .bind(run)
    .fetch_all(pool)
    .await
}

async fn assert_cascade(pool: &PgPool, run: Uuid, expected: &str) -> Test {
    let runs = descendants(pool, run).await?;
    assert_eq!(runs.len(), 4);
    assert!(
        runs.iter().all(|(_, status)| status == expected),
        "{runs:?}"
    );
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id IN (
            WITH RECURSIVE tree AS (
                SELECT run_id FROM flow.run WHERE run_id = $1
                UNION ALL
                SELECT child.run_id FROM flow.run child JOIN tree parent ON child.parent_run = parent.run_id
            )
            SELECT run_id FROM tree
        ) AND state IN ('queued', 'running')",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(live, 0);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn owner_control_cascades_cancel_and_kill_through_nested_waits() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = nested_wait();

    let first = owner::start_yaml(pool, PROJECT, "cancel", &source, json!({})).await?;
    let mut owner = driver(pool, first).await?;
    for (key, event, expected) in [
        ("cancel", Event::Cancel(Target::Root), "cancelled"),
        ("kill", Event::Kill(Target::Root), "cancelled"),
    ] {
        let run = owner::start_yaml(pool, PROJECT, key, &source, json!({})).await?;
        for _ in 0..8 {
            owner.tick().await?;
        }
        assert_eq!(descendants(pool, run).await?.len(), 4);
        assert!(owner::control(pool, PROJECT, run, key, &event).await?);
        for _ in 0..16 {
            owner.tick().await?;
            if projects::status(pool, PROJECT, run).await?.as_deref() == Some(expected)
                && descendants(pool, run)
                    .await?
                    .iter()
                    .all(|(_, status)| status == expected)
            {
                break;
            }
        }
        assert_cascade(pool, run, expected).await?;
    }
    Ok(())
}
