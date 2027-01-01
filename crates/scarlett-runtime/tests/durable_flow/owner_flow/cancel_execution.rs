use super::*;
use scarlett_runtime::flow::store::{codec, inbox, turn, types::Save};

const RESTART: &str = "nodes:\n  first: {step: noop, next: {to: waiting, restart: true}}\n  waiting: {step: ask, config: {question: Ready}}\n";

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancellation_of_prior_execution_cannot_cancel_real_restart() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("cancel-restarted-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "restart", RESTART, json!({})).await?;
    let (mut driver, _) = driver(pool, run, "cancel-restarted-owner").await?;
    for _ in 0..8 {
        driver.tick().await?;
        if wait_key(pool, run).await.is_ok() {
            break;
        }
    }
    let key = wait_key(pool, run).await?;
    assert_eq!(key.execution, 1);
    assert!(!owner::cancel_execution(pool, &project, run, 0).await?);
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("running")
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND dedupe_key LIKE 'external:cancel:%'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(count, 0);
    assert!(owner::answer(pool, &project, key, json!("yes")).await?);
    for _ in 0..8 {
        driver.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("success") {
            break;
        }
    }
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("success")
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn queued_cancellation_blocks_restart_and_stays_in_its_execution() -> Result<(), sqlx::Error>
{
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("cancel-before-restart-{}", Uuid::new_v4());
    let run = owner::start_yaml(pool, &project, "restart", RESTART, json!({})).await?;
    let lease = super::super::lease(pool, run, "cancel-before-restart").await?;
    let pending = inbox::pending(pool, &lease).await?;
    assert_eq!(pending.len(), 1);
    assert!(owner::cancel_execution(pool, &project, run, 0).await?);
    let restart = Save {
        applied: pending.iter().map(|message| message.id).collect(),
        records: vec![scarlett_runtime::flow::store::types::Record {
            origin: "host".into(),
            body: pending
                .first()
                .ok_or(sqlx::Error::RowNotFound)?
                .body
                .to_owned(),
        }],
        restart: Some("{}".into()),
        ..Save::default()
    };
    assert!(matches!(turn::save(pool, &lease, &restart).await,
        Err(sqlx::Error::Protocol(message)) if message == "terminal save has unapplied inbox messages"));
    super::super::expire(pool, lease.shard).await?;
    let (mut driver, _) = driver(pool, run, "cancel-before-restart-owner").await?;
    for _ in 0..8 {
        driver.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("cancelled") {
            break;
        }
    }
    let current: (i32, String) =
        sqlx::query_as("SELECT execution,status FROM flow.run WHERE run_id=$1")
            .bind(run)
            .fetch_one(pool)
            .await?;
    assert_eq!(current, (0, "cancelled".into()));
    let restarts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id=$1 AND dedupe_key LIKE 'restart:%'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(restarts, 0);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn queued_cancellation_prevents_nested_workflow_start() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("cancel-child-{}", Uuid::new_v4());
    let source = "nodes:\n  child:\n    step: workflow\n    config:\n      workflow: |\n        nodes: {waiting: {step: ask, config: {question: Ready}}}\n";
    let run = owner::start_yaml(pool, &project, "child", source, json!({})).await?;
    assert!(owner::cancel_execution(pool, &project, run, 0).await?);
    let (mut driver, _) = driver(pool, run, "cancel-child-owner").await?;
    for _ in 0..8 {
        driver.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("cancelled") {
            break;
        }
    }
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("cancelled")
    );
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE parent_run=$1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    assert_eq!(children, 0);
    Ok(())
}

async fn start(pool: &PgPool, project: &str) -> Result<Uuid, sqlx::Error> {
    owner::start_yaml(
        pool,
        project,
        "cancel-execution",
        "nodes: {wait: {step: ask, config: {question: Ready}}}\n",
        json!({}),
    )
    .await
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancellation_is_root_only_deduplicated_and_namespaced() -> Result<(), sqlx::Error> {
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("cancel-execution-{}", Uuid::new_v4());
    let run = start(pool, &project).await?;
    let (mut driver, _) = driver(pool, run, "execution-cancel-owner").await?;
    driver.tick().await?;
    assert!(
        owner::control(
            pool,
            &project,
            run,
            "cancel-execution",
            &Event::Cancel(Target::Root)
        )
        .await?
    );
    assert!(owner::cancel_execution(pool, &project, run, 0).await?);
    assert!(!owner::cancel_execution(pool, &project, run, 0).await?);
    let bodies: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = 'external:cancel:0'",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    assert_eq!(bodies.len(), 1);
    let body = bodies.first().ok_or(sqlx::Error::RowNotFound)?;
    let event: Event = serde_json::from_str(&codec::unpack(body)?)
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    assert!(matches!(event, Event::Cancel(Target::Root)));
    for _ in 0..8 {
        driver.tick().await?;
        if projects::status(pool, &project, run).await?.as_deref() == Some("cancelled") {
            break;
        }
    }
    assert_eq!(
        projects::status(pool, &project, run).await?.as_deref(),
        Some("cancelled")
    );
    assert!(!owner::cancel_execution(pool, &project, run, 0).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires SCARLETT_PG_WORKFLOW_TEST_URL"]
async fn cancellation_rejects_missing_wrong_project_and_stale_execution() -> Result<(), sqlx::Error>
{
    let db = super::super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let project = format!("cancel-stale-{}", Uuid::new_v4());
    let run = start(pool, &project).await?;
    assert!(matches!(
        owner::cancel_execution(pool, &project, Uuid::new_v4(), 0).await,
        Err(sqlx::Error::RowNotFound)
    ));
    assert!(matches!(
        owner::cancel_execution(pool, "wrong-project", run, 0).await,
        Err(sqlx::Error::RowNotFound)
    ));
    assert!(!owner::cancel_execution(pool, &project, run, 1).await?);
    assert!(!owner::cancel_execution(pool, &project, run, -1).await?);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND dedupe_key LIKE 'external:cancel:%'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    assert_eq!(count, 0);
    assert!(owner::cancel_execution(pool, &project, run, 0).await?);
    Ok(())
}
