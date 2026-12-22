use std::{
    error::Error,
    time::{SystemTime, UNIX_EPOCH},
};

use scarlett_runtime::pg::workflow_snapshot_compat::{
    MAX_WORKFLOW_RUN_DETAIL_BYTES, WorkflowRunDetailError, WorkflowRunDetailTime,
    read_v2_workflow_run_detail, read_v2_workflow_run_detail_scoped,
};
use serde_json::json;
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

fn unique_names(prefix: &str) -> Result<(String, String), Box<dyn Error>> {
    let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    Ok((format!("{prefix}-{suffix}"), format!("run-{suffix}")))
}

async fn seed_run(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    resource_id: Option<&str>,
    header: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_runs
           (workflow_name, run_id, "resourceId", status, header, "lastSeq", "startStateSeq",
            "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "runToken",
            "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, $3, 'running', $4::jsonb, 1, 0, false, 1, 0, 0,
                   'detail-token', '2026-01-01', '2026-01-01', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"#,
    )
    .bind(workflow)
    .bind(run)
    .bind(resource_id)
    .bind(header)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_state(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    payload: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_run_entries
         (workflow_name, run_id, seq, kind, step_id, payload)
         VALUES ($1, $2, 1, 'state', NULL, $3::jsonb)",
    )
    .bind(workflow)
    .bind(run)
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(())
}

fn assert_instant(detail: &scarlett_runtime::pg::workflow_snapshot_compat::WorkflowRunDetailRow) {
    let expected = Some(WorkflowRunDetailTime::Instant(1_767_225_600_000));
    assert_eq!(detail.created_at, expected);
    assert_eq!(detail.updated_at, expected);
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn detail_charges_header_bytes_and_keeps_resource_scope_precedence()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let (workflow, run) = unique_names("detail-header")?;
    let header = json!({"blob": "x".repeat(9 * 1024 * 1024)}).to_string();
    seed_run(&pool, &workflow, &run, Some("resource-a"), &header).await?;
    seed_state(&pool, &workflow, &run, r#"{"answer":42}"#).await?;

    assert!(matches!(
        read_v2_workflow_run_detail(&pool, &workflow, &run).await,
        Err(WorkflowRunDetailError::Budget)
    ));
    assert!(matches!(
        read_v2_workflow_run_detail_scoped(&pool, &workflow, &run, Some("resource-a")).await,
        Err(WorkflowRunDetailError::Budget)
    ));
    assert_eq!(
        read_v2_workflow_run_detail_scoped(&pool, &workflow, &run, Some("resource-b")).await?,
        None
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn detail_keeps_run_columns_and_charges_resource_bytes_against_the_budget()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let (workflow, run) = unique_names("detail-columns")?;
    let resource_id = "r".repeat(MAX_WORKFLOW_RUN_DETAIL_BYTES as usize - 4096);
    seed_run(&pool, &workflow, &run, Some(&resource_id), r#"{"s":1}"#).await?;
    seed_state(&pool, &workflow, &run, r#"{"answer":42}"#).await?;

    let detail = read_v2_workflow_run_detail(&pool, &workflow, &run)
        .await?
        .ok_or("detail missing")?;
    assert_eq!(detail.resource_id.as_deref(), Some(resource_id.as_str()));
    assert_instant(&detail);
    assert_eq!(detail.snapshot["value"], json!({"answer": 42}));
    assert_eq!(detail.snapshot["s"], json!(1));
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn detail_rejects_journal_over_the_remaining_budget() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let (workflow, run) = unique_names("detail-journal")?;
    seed_run(&pool, &workflow, &run, None, r#"{"s":1}"#).await?;
    seed_state(
        &pool,
        &workflow,
        &run,
        &json!({"blob": "y".repeat(9 * 1024 * 1024)}).to_string(),
    )
    .await?;

    assert!(matches!(
        read_v2_workflow_run_detail(&pool, &workflow, &run).await,
        Err(WorkflowRunDetailError::Budget)
    ));
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn detail_rejects_journal_when_resource_id_uses_remaining_budget()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let (workflow, run) = unique_names("detail-resource-budget")?;
    let resource_id = "r".repeat(MAX_WORKFLOW_RUN_DETAIL_BYTES as usize - 64);
    seed_run(&pool, &workflow, &run, Some(&resource_id), r#"{"s":1}"#).await?;
    let payload = json!({"blob": "x".repeat(245)}).to_string();
    assert_eq!(payload.len(), 256);
    seed_state(&pool, &workflow, &run, &payload).await?;

    assert!(matches!(
        read_v2_workflow_run_detail(&pool, &workflow, &run).await,
        Err(WorkflowRunDetailError::Budget)
    ));
    Ok(())
}
