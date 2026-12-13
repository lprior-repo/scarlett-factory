use std::error::Error;

use mastra_pg::{
    WorkflowStorageVersion,
    workflow_delete::{delete_workflow_run_by_id, prune_workflow_runs_batch},
    workflow_owner_leases::claim_run_ownership,
    workflow_state_reads::load_workflow_run_state,
    workflow_write_fence::RunWriteFence,
};
use serde_json::{Value, json};
use sqlx::PgPool;

mod support;

async fn insert_run(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    updated: &str,
    shared: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO public.mastra_workflow_runs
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
        r#"INSERT INTO public.mastra_workflow_snapshot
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
    sqlx::query("DELETE FROM public.mastra_workflow_run_entries WHERE workflow_name = ANY($1)")
        .bind(workflows)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.mastra_workflow_runs WHERE workflow_name = ANY($1)")
        .bind(workflows)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.mastra_workflow_snapshot WHERE workflow_name = ANY($1)")
        .bind(workflows)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM public.mastra_workflow_run_owners WHERE \"runId\" = ANY($1)")
        .bind(["same-id", "fenced-id"].as_slice())
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn deletes_by_composite_key_version_fence_nested_state_and_aged_batch()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let prefix = format!("workflow-delete-{}", std::process::id());
    let workflows = [
        format!("{prefix}-v2-a"),
        format!("{prefix}-v2-b"),
        format!("{prefix}-v1"),
        format!("{prefix}-v2-child"),
        format!("{prefix}-v2-draft-child"),
        format!("{prefix}-unspecified"),
        format!("{prefix}-fenced"),
        format!("{prefix}-aged"),
    ];
    let names = workflows.iter().map(String::as_str).collect::<Vec<_>>();
    cleanup(&pool, &names).await?;

    let (v2_a, v2_b, v1, child, draft_child, unspecified, fenced, aged) = (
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
    insert_run(&pool, unspecified, "all-id", "2026-01-01T00:00:00Z", false).await?;
    insert_run(&pool, fenced, "fenced-id", "2026-01-01T00:00:00Z", false).await?;
    insert_run(&pool, aged, "aged-oldest", "2020-01-01T00:00:00Z", false).await?;
    insert_run(&pool, aged, "aged-next", "2021-01-01T00:00:00Z", false).await?;
    insert_run(&pool, aged, "aged-new", "2030-01-01T00:00:00Z", false).await?;
    insert_snapshot(&pool, v2_a, "same-id").await?;
    insert_snapshot(&pool, v2_b, "same-id").await?;
    insert_snapshot(&pool, v1, "same-id").await?;
    insert_snapshot(&pool, unspecified, "all-id").await?;

    sqlx::query(
        r#"INSERT INTO public.mastra_workflow_run_entries
           (workflow_name, run_id, seq, kind, step_id, payload)
           VALUES ($1, 'same-id', 1, 'state', NULL, '{"origin":"committed"}'),
                  ($1, 'same-id', 2, 'state-draft', NULL,
                   '{"on":{"seq":1},"ops":[{"op":"set","path":["draft"],"value":true}]}'),
                  ($2, 'child-id', 1, 'state-base', NULL,
                   jsonb_build_object('workflowName',$1,'runId','same-id','seq',1)),
                  ($3, 'draft-child-id', 1, 'state-base', NULL,
                   jsonb_build_object('workflowName',$1,'runId','same-id','seq',2,'draft',true))"#,
    )
    .bind(v2_a)
    .bind(child)
    .bind(draft_child)
    .execute(&pool)
    .await?;
    claim_run_ownership(&pool, "same-id", "retained-owner", 60_000, false, None).await?;

    delete_workflow_run_by_id(
        &pool,
        v2_a,
        "same-id",
        Some(WorkflowStorageVersion::V2),
        None,
    )
    .await?;
    assert!(!run_exists(&pool, v2_a, "same-id").await?);
    assert!(run_exists(&pool, v2_b, "same-id").await?);
    assert!(ownership_exists(&pool, "same-id").await?);
    assert!(snapshot_exists(&pool, v2_a, "same-id").await?);
    let committed: Value = entry_payload(&pool, child, "child-id").await?;
    let draft: Value = entry_payload(&pool, draft_child, "draft-child-id").await?;
    assert_eq!(committed, json!({"origin":"committed"}));
    assert_eq!(draft, json!({"origin":"committed","draft":true}));
    assert_eq!(
        load_workflow_run_state(&pool, child, "child-id", None, None).await?,
        Some(json!({"origin":"committed"}))
    );
    assert_eq!(
        load_workflow_run_state(&pool, draft_child, "draft-child-id", None, None).await?,
        Some(json!({"origin":"committed","draft":true}))
    );

    delete_workflow_run_by_id(&pool, v1, "same-id", Some(WorkflowStorageVersion::V1), None).await?;
    assert!(!snapshot_exists(&pool, v1, "same-id").await?);
    assert!(run_exists(&pool, v2_b, "same-id").await?);
    assert!(snapshot_exists(&pool, v2_b, "same-id").await?);

    delete_workflow_run_by_id(&pool, unspecified, "all-id", None, None).await?;
    assert!(!run_exists(&pool, unspecified, "all-id").await?);
    assert!(!snapshot_exists(&pool, unspecified, "all-id").await?);

    let claim =
        claim_run_ownership(&pool, "fenced-id", "delete-owner", 60_000, false, None).await?;
    let claim = claim.record.ok_or("ownership claim missing")?;
    let stale_fence = RunWriteFence {
        run_id: "fenced-id",
        generation: claim.generation - 1,
        owner_id: "delete-owner",
    };
    assert!(
        delete_workflow_run_by_id(
            &pool,
            fenced,
            "fenced-id",
            Some(WorkflowStorageVersion::V2),
            Some(stale_fence),
        )
        .await
        .is_err()
    );
    assert!(run_exists(&pool, fenced, "fenced-id").await?);
    assert!(ownership_exists(&pool, "fenced-id").await?);

    assert_eq!(
        prune_workflow_runs_batch(&pool, "2025-01-01T00:00:00Z", 1).await?,
        1
    );
    assert!(!run_exists(&pool, aged, "aged-oldest").await?);
    assert!(run_exists(&pool, aged, "aged-next").await?);
    assert!(run_exists(&pool, aged, "aged-new").await?);
    cleanup(&pool, &names).await?;
    Ok(())
}

async fn run_exists(pool: &PgPool, workflow: &str, run: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM public.mastra_workflow_runs WHERE workflow_name=$1 AND run_id=$2)")
        .bind(workflow)
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn snapshot_exists(pool: &PgPool, workflow: &str, run: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM public.mastra_workflow_snapshot WHERE workflow_name=$1 AND run_id=$2)")
        .bind(workflow)
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn entry_payload(pool: &PgPool, workflow: &str, run: &str) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar("SELECT payload FROM public.mastra_workflow_run_entries WHERE workflow_name=$1 AND run_id=$2 AND seq=1")
        .bind(workflow)
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn ownership_exists(pool: &PgPool, run: &str) -> Result<bool, sqlx::Error> {
    let row = sqlx::query("SELECT 1 FROM public.mastra_workflow_run_owners WHERE \"runId\"=$1")
        .bind(run)
        .fetch_optional(pool)
        .await?;
    Ok(row.is_some())
}
