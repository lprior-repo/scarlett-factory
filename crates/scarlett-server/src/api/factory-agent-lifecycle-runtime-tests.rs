use super::{Cursor, IDLE_LIMIT, WORKFLOW, status};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::json;
use sqlx::PgPool;
use std::{error::Error, time::Duration};
use tokio::time::Instant;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const OWNER: &str = "lifecycle-owner";
const AGENT: &str = "code-agent";

async fn fixture() -> TestResult<(ReplayDb, PgPool)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    Ok((db, pool))
}

async fn create_schema(pool: &PgPool, snapshot_type: &str) -> TestResult {
    let snapshot_type = match snapshot_type {
        "text" | "jsonb" => snapshot_type,
        _ => return Err("unsupported snapshot test type".into()),
    };
    sqlx::raw_sql(
        r#"
        DROP TABLE IF EXISTS public.scarlett_workflow_run_entries CASCADE;
        DROP TABLE IF EXISTS public.scarlett_workflow_snapshot CASCADE;
        "#,
    )
    .execute(pool)
    .await?;
    sqlx::raw_sql(&format!(
        r#"
        CREATE TABLE public.scarlett_workflow_snapshot (
            workflow_name text NOT NULL,
            run_id text NOT NULL,
            snapshot {snapshot_type} NOT NULL,
            PRIMARY KEY (workflow_name, run_id)
        );
        CREATE TABLE public.scarlett_workflow_run_entries (
            workflow_name text NOT NULL,
            run_id text NOT NULL,
            seq integer NOT NULL,
            kind text NOT NULL,
            payload jsonb NOT NULL,
            PRIMARY KEY (workflow_name, run_id, seq)
        );
        "#,
    ))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_run(pool: &PgPool, snapshot_type: &str, run_id: &str, state: &str) -> TestResult {
    let snapshot = json!({
        "agentId": AGENT,
        "owner": OWNER,
        "status": state,
        "count": i32::from(state == "running")
    });
    if snapshot_type == "text" {
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_snapshot
            (workflow_name,run_id,snapshot) VALUES ($1,$2,$3::text)"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(snapshot.to_string())
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_snapshot
            (workflow_name,run_id,snapshot) VALUES ($1,$2,$3::jsonb)"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(sqlx::types::Json(snapshot))
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn seed_event(pool: &PgPool, run_id: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_run_entries
        (workflow_name,run_id,seq,kind,payload) VALUES ($1,$2,0,'agent-event',$3)"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(sqlx::types::Json(json!({"type":"test-event"})))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn status_and_replay_support_text_and_jsonb_snapshots() -> TestResult {
    let (_db, pool) = fixture().await?;
    for snapshot_type in ["text", "jsonb"] {
        create_schema(&pool, snapshot_type).await?;
        seed_run(&pool, snapshot_type, "running", "running").await?;
        seed_event(&pool, "running").await?;
        seed_run(&pool, snapshot_type, "finished", "finished").await?;

        assert_eq!(status(&pool, AGENT, "running", OWNER).await?, Some(true));
        assert_eq!(status(&pool, AGENT, "finished", OWNER).await?, Some(false));
        assert_eq!(status(&pool, AGENT, "missing", OWNER).await?, None);
        assert_eq!(
            status(&pool, "another-agent", "running", OWNER).await?,
            None
        );
        assert_eq!(
            status(&pool, AGENT, "running", "another-owner").await?,
            None
        );
        let mut foreign_owner = Cursor {
            pool: pool.clone(),
            run_id: "running".to_owned(),
            owner: "another-owner".to_owned(),
            agent_id: AGENT.to_owned(),
            offset: 0,
            idle: Instant::now() + Duration::from_secs(1),
        };
        assert!(matches!(foreign_owner.next().await, Err(sqlx::Error::RowNotFound)));
        let mut foreign_agent = Cursor {
            pool: pool.clone(),
            run_id: "running".to_owned(),
            owner: OWNER.to_owned(),
            agent_id: "another-agent".to_owned(),
            offset: 0,
            idle: Instant::now() + Duration::from_secs(1),
        };
        assert!(matches!(foreign_agent.next().await, Err(sqlx::Error::RowNotFound)));

        let mut running = Cursor {
            pool: pool.clone(),
            run_id: "running".to_owned(),
            owner: OWNER.to_owned(),
            agent_id: AGENT.to_owned(),
            offset: 0,
            idle: Instant::now() + IDLE_LIMIT,
        };
        assert_eq!(
            running.next().await?,
            Some("data: {\"type\":\"test-event\"}\n\n".to_owned())
        );

        let mut finished = Cursor {
            pool: pool.clone(),
            run_id: "finished".to_owned(),
            owner: OWNER.to_owned(),
            agent_id: AGENT.to_owned(),
            offset: 0,
            idle: Instant::now() + Duration::from_secs(1),
        };
        assert_eq!(finished.next().await?, None);
    }
    Ok(())
}
