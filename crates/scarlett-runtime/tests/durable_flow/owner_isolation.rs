#![cfg(feature = "flow-engine")]

use scarlett_flow::Event;
use scarlett_flow::engine::Target;
use scarlett_runtime::flow::owner::{self, Owner, StandardPolicy};
use scarlett_runtime::flow::store::types::StepKey;
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const PROJECT: &str = "owner-isolation";
const SOURCE: &str = "nodes: {wait: {step: ask, config: {question: Ready}}}\n";

async fn live_ask(
    pool: &PgPool,
    project: &str,
    key: &str,
) -> Result<(Uuid, StepKey, Owner<StandardPolicy>), sqlx::Error> {
    let run = owner::start_yaml(pool, project, key, SOURCE, json!({})).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut owner = Owner::new(
        pool.to_owned(),
        format!("{key}-owner"),
        format!("{key}-machine"),
        StandardPolicy::default(),
    );
    assert!(owner.claim(shard).await?);
    owner.tick().await?;
    let row = sqlx::query(
        "SELECT execution, firing, attempt FROM flow.step
         WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'
         ORDER BY firing LIMIT 1",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    let wait = StepKey {
        run_id: run,
        execution: row.try_get("execution")?,
        firing: row.try_get("firing")?,
        attempt: row.try_get("attempt")?,
    };
    Ok((run, wait, owner))
}

async fn counts(pool: &PgPool, run: Uuid) -> Result<(i64, i64), sqlx::Error> {
    let row = sqlx::query(
        "SELECT
            (SELECT count(*) FROM flow.record WHERE run_id = $1) AS records,
            (SELECT count(*) FROM flow.inbox WHERE run_id = $1) AS controls",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    Ok((row.try_get("records")?, row.try_get("controls")?))
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn inspect_is_project_scoped_for_a_live_ask() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    owner::install(&db.pool).await?;
    let project = format!("{PROJECT}-inspect-{}", Uuid::new_v4());
    let other = format!("{PROJECT}-other-{}", Uuid::new_v4());
    let (run, _, _) = live_ask(&db.pool, &project, "inspect").await?;
    let before = counts(&db.pool, run).await?;
    assert!(owner::inspect(&db.pool, &other, run).await.is_err());
    assert_eq!(counts(&db.pool, run).await?, before);
    let report = owner::inspect(&db.pool, &project, run).await?;
    assert_eq!(report["status"], "running");
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn answer_is_project_scoped_for_a_live_ask() -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    owner::install(&db.pool).await?;
    let project = format!("{PROJECT}-answer-{}", Uuid::new_v4());
    let other = format!("{PROJECT}-other-{}", Uuid::new_v4());
    let (run, key, mut owner) = live_ask(&db.pool, &project, "answer").await?;
    let before = counts(&db.pool, run).await?;
    assert!(!owner::answer(&db.pool, &other, key, json!("yes")).await?);
    assert_eq!(counts(&db.pool, run).await?, before);
    assert!(owner::answer(&db.pool, &project, key, json!("yes")).await?);
    for _ in 0..8 {
        owner.tick().await?;
        if owner::inspect(&db.pool, &project, run).await?["status"] == "success" {
            break;
        }
    }
    assert_eq!(
        owner::inspect(&db.pool, &project, run).await?["status"],
        "success"
    );
    Ok(())
}

async fn control_is_project_scoped(
    event: Event,
    status: &str,
    key: &str,
) -> Result<(), sqlx::Error> {
    let db = super::fixture().await?;
    owner::install(&db.pool).await?;
    let project = format!("{PROJECT}-{key}-{}", Uuid::new_v4());
    let other = format!("{PROJECT}-other-{}", Uuid::new_v4());
    let (run, _, mut owner) = live_ask(&db.pool, &project, key).await?;
    let before = counts(&db.pool, run).await?;
    assert!(!owner::control(&db.pool, &other, run, &format!("{key}-wrong"), &event).await?);
    assert_eq!(counts(&db.pool, run).await?, before);
    assert!(owner::control(&db.pool, &project, run, &format!("{key}-right"), &event).await?);
    for _ in 0..8 {
        owner.tick().await?;
        if owner::inspect(&db.pool, &project, run).await?["status"] == status {
            break;
        }
    }
    assert_eq!(
        owner::inspect(&db.pool, &project, run).await?["status"],
        status
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn root_cancel_is_project_scoped_for_a_live_ask() -> Result<(), sqlx::Error> {
    control_is_project_scoped(Event::Cancel(Target::Root), "cancelled", "cancel").await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn root_kill_is_project_scoped_for_a_live_ask() -> Result<(), sqlx::Error> {
    control_is_project_scoped(Event::Kill(Target::Root), "cancelled", "kill").await
}
