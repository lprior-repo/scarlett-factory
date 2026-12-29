use std::error::Error;

use scarlett_runtime::pg::{
    workflow_lifecycle::{
        WorkflowLifecycleError, WorkflowRunResourceScope, delete_claimed_v2_workflow_run,
        delete_v2_workflow_run,
    },
    workflow_owner_leases::claim_run_ownership,
    workflow_state_reads::load_workflow_run_state,
    workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError},
};
use serde_json::json;
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

async fn insert_run(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    updated: &str,
    shared: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_runs
           (workflow_name, run_id, status, header, "lastSeq", "startStateSeq", "stateShared",
            "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt",
            "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, 'running', '{}'::jsonb, 2, 0, $3, 2, 0, 0, 'delete-token',
                   $4::timestamptz, $4::timestamptz, $4::timestamptz, $4::timestamptz)"#,
    )
    .bind(workflow)
    .bind(run)
    .bind(shared)
    .bind(updated)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_snapshot(pool: &PgPool, workflow: &str, run: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_snapshot
           (workflow_name, run_id, snapshot, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, $2, '{"version":1}'::jsonb, '2026-01-01', '2026-01-01',
                   '2026-01-01', '2026-01-01')"#,
    )
    .bind(workflow)
    .bind(run)
    .execute(pool)
    .await?;
    Ok(())
}

async fn cleanup(pool: &PgPool, workflows: &[&str]) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM public.scarlett_workflow_run_entries WHERE workflow_name = ANY($1)")
        .bind(workflows)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = ANY($1)")
        .bind(workflows)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_snapshot WHERE workflow_name = ANY($1)")
        .bind(workflows)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.scarlett_workflow_run_owners WHERE \"runId\" = ANY($1)")
        .bind(["same-id", "fenced-id"].as_slice())
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn native_deletion_respects_fences_and_preserves_shared_state() -> Result<(), Box<dyn Error>>
{
    let pool = support::pool().await?;
    let prefix = format!("workflow-delete-{}", std::process::id());
    let workflows = [
        format!("{prefix}-v2-a"),
        format!("{prefix}-v2-b"),
        format!("{prefix}-v2-child"),
        format!("{prefix}-v2-draft-child"),
        format!("{prefix}-v2-unshared-parent"),
        format!("{prefix}-v2-unshared-child"),
        format!("{prefix}-unspecified"),
        format!("{prefix}-fenced"),
    ];
    let names = workflows.iter().map(String::as_str).collect::<Vec<_>>();
    cleanup(&pool, &names).await?;

    let (v2_a, v2_b, child, draft_child, unshared_parent, unshared_child, unspecified, fenced) = (
        &workflows[0],
        &workflows[1],
        &workflows[2],
        &workflows[3],
        &workflows[4],
        &workflows[5],
        &workflows[6],
        &workflows[7],
    );
    insert_run(&pool, v2_a, "same-id", "2026-01-01T00:00:00Z", true).await?;
    insert_run(&pool, v2_b, "same-id", "2026-01-01T00:00:00Z", false).await?;
    insert_run(&pool, child, "child-id", "2026-01-01T00:00:00Z", false).await?;
    insert_run(
        &pool,
        draft_child,
        "draft-child-id",
        "2026-01-01T00:00:00Z",
        false,
    )
    .await?;
    insert_run(
        &pool,
        unshared_parent,
        "unshared-parent-id",
        "2026-01-01T00:00:00Z",
        false,
    )
    .await?;
    insert_run(
        &pool,
        unshared_child,
        "unshared-child-id",
        "2026-01-01T00:00:00Z",
        false,
    )
    .await?;
    insert_run(&pool, unspecified, "all-id", "2026-01-01T00:00:00Z", false).await?;
    insert_run(&pool, fenced, "fenced-id", "2026-01-01T00:00:00Z", false).await?;
    insert_snapshot(&pool, v2_a, "same-id").await?;
    insert_snapshot(&pool, v2_b, "same-id").await?;
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_engine_events (workflow_name, run_id, seq, digest, record, total_bytes) VALUES ($1, 'same-id', 1, 'delete-a', '{}', 2), ($2, 'same-id', 1, 'delete-b', '{}', 2)",
    )
    .bind(v2_a)
    .bind(v2_b)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_run_entries
           (workflow_name, run_id, seq, kind, step_id, payload)
           VALUES ($1, 'same-id', 1, 'state', NULL, '{"origin":"committed"}'),
                  ($1, 'same-id', 2, 'state-draft', NULL,
                   '{"on":{"seq":1},"ops":[{"op":"set","path":["draft"],"value":true}]}'),
                  ($2, 'child-id', 1, 'state-base', NULL,
                   jsonb_build_object('workflowName',$1,'runId','same-id','seq',1)),
                  ($3, 'draft-child-id', 1, 'state-base', NULL,
                   jsonb_build_object('workflowName',$1,'runId','same-id','seq',2,'draft',true)),
                  ($4, 'unshared-child-id', 1, 'state-base', NULL,
                   jsonb_build_object('workflowName',$5,'runId','unshared-parent-id','seq',1)),
                  ($5, 'unshared-parent-id', 1, 'state', NULL, '{"origin":"unshared"}')"#,
    )
    .bind(v2_a)
    .bind(child)
    .bind(draft_child)
    .bind(unshared_child)
    .bind(unshared_parent)
    .execute(&pool)
    .await?;
    claim_run_ownership(&pool, "same-id", "retained-owner", 0, false, None).await?;

    assert!(matches!(
        delete_v2_workflow_run(&pool, v2_a, "same-id", WorkflowRunResourceScope::Unscoped).await,
        Err(WorkflowLifecycleError::SharedLineage { .. })
    ));
    assert!(matches!(
        delete_v2_workflow_run(
            &pool,
            unshared_parent,
            "unshared-parent-id",
            WorkflowRunResourceScope::Unscoped
        )
        .await,
        Err(WorkflowLifecycleError::SharedLineage { .. })
    ));
    assert!(run_exists(&pool, unshared_parent, "unshared-parent-id").await?);
    assert!(
        delete_v2_workflow_run(&pool, v2_b, "same-id", WorkflowRunResourceScope::Unscoped).await?
    );
    assert!(run_exists(&pool, v2_a, "same-id").await?);
    assert!(!run_exists(&pool, v2_b, "same-id").await?);
    assert_eq!(engine_event_count(&pool, v2_a, "same-id").await?, 1);
    assert_eq!(engine_event_count(&pool, v2_b, "same-id").await?, 0);
    assert!(snapshot_exists(&pool, v2_a, "same-id").await?);
    assert!(snapshot_exists(&pool, v2_b, "same-id").await?);
    assert_eq!(
        load_workflow_run_state(&pool, child, "child-id", None, None).await?,
        Some(json!({"origin":"committed"}))
    );
    assert_eq!(
        load_workflow_run_state(&pool, draft_child, "draft-child-id", None, None).await?,
        Some(json!({"origin":"committed","draft":true}))
    );

    assert!(
        delete_v2_workflow_run(
            &pool,
            unspecified,
            "all-id",
            WorkflowRunResourceScope::Unscoped
        )
        .await?
    );
    assert!(!run_exists(&pool, unspecified, "all-id").await?);
    let claim =
        claim_run_ownership(&pool, "fenced-id", "delete-owner", 60_000, false, None).await?;
    let claim = claim.record.ok_or("ownership claim missing")?;
    let stale_fence = RunWriteFence {
        run_id: "fenced-id",
        generation: claim.generation - 1,
        owner_id: "delete-owner",
    };
    assert!(matches!(
        delete_claimed_v2_workflow_run(&pool, fenced, stale_fence).await,
        Err(WorkflowLifecycleError::Fence(
            WorkflowWriteFenceError::Conflict { .. }
        ))
    ));
    assert!(run_exists(&pool, fenced, "fenced-id").await?);
    assert!(ownership_exists(&pool, "fenced-id").await?);

    cleanup(&pool, &names).await?;
    Ok(())
}

async fn snapshot_exists(pool: &PgPool, workflow: &str, run: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2)")
        .bind(workflow)
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn run_exists(pool: &PgPool, workflow: &str, run: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2)")
        .bind(workflow)
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn ownership_exists(pool: &PgPool, run: &str) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT 1 FROM public.scarlett_workflow_run_owners WHERE \"runId\"=$1")
        .bind(run)
        .fetch_optional(pool)
        .await?;
    Ok(row.is_some())
}

async fn engine_event_count(pool: &PgPool, workflow: &str, run: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_engine_events WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(workflow)
    .bind(run)
    .fetch_one(pool)
    .await
}
