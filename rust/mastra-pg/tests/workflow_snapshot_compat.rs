use std::{
    error::Error,
    time::{SystemTime, UNIX_EPOCH},
};

use mastra_pg::{
    WorkflowStorageVersion::{V1, V2},
    workflow_snapshot_compat::{get_workflow_run_by_id, load_workflow_snapshot},
};
use serde_json::json;
use sqlx::PgPool;

mod support;

async fn legacy_schema(pool: &PgPool, suffix: u128) -> Result<String, Box<dyn Error>> {
    let schema = format!("mastra_snapshot_compat_{suffix}");
    sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
        .execute(pool)
        .await?;
    sqlx::query(&format!(
        "CREATE TABLE \"{schema}\".mastra_workflow_snapshot (
            workflow_name text NOT NULL, run_id text NOT NULL, \"resourceId\" text,
            snapshot text NOT NULL, \"createdAt\" timestamptz NOT NULL,
            \"updatedAt\" timestamptz NOT NULL, \"createdAtZ\" timestamptz,
            \"updatedAtZ\" timestamptz, PRIMARY KEY (workflow_name, run_id))"
    ))
    .execute(pool)
    .await?;
    Ok(schema)
}

async fn seed_legacy(
    pool: &PgPool,
    schema: &str,
    workflow_name: &str,
    run_id: &str,
    created: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(&format!(
        "INSERT INTO \"{schema}\".mastra_workflow_snapshot
         (workflow_name, run_id, \"resourceId\", snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\")
         VALUES ($1, $2, NULL, $3, $4::timestamptz, $4::timestamptz, $4::timestamptz, $4::timestamptz)
         ON CONFLICT (workflow_name, run_id) DO UPDATE SET \"createdAt\" = EXCLUDED.\"createdAt\",
         \"updatedAt\" = EXCLUDED.\"updatedAt\", \"createdAtZ\" = EXCLUDED.\"createdAtZ\",
         \"updatedAtZ\" = EXCLUDED.\"updatedAtZ\", snapshot = EXCLUDED.snapshot"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .bind(r#"{"status":"legacy"}"#)
    .bind(created)
    .execute(pool)
    .await?;
    Ok(())
}
async fn seed_v2(pool: &PgPool, workflow_name: &str, run_id: &str) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        "INSERT INTO public.mastra_workflow_runs
         (workflow_name, run_id, \"resourceId\", status, header, \"lastSeq\", \"startStateSeq\",
          \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \"runToken\",
          \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\")
         VALUES ($1, $2, NULL, 'running', '{\"status\":\"running\"}', 2, 0, false, 2, 0, 0,
                 'compat-token', '2026-01-01', '2026-01-01', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(workflow_name)
    .bind(run_id)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO public.mastra_workflow_run_entries
         (workflow_name, run_id, seq, kind, step_id, payload)
         VALUES ($1, $2, 1, 'state', NULL, '{\"answer\":42}'),
                ($1, $2, 2, 'step', 'input', '{\"status\":\"success\",\"output\":\"journal\"}')",
    )
    .bind(workflow_name)
    .bind(run_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn snapshot_reads_prefer_v2_and_explicit_version_never_falls_through()
-> Result<(), Box<dyn Error>> {
    // Given one isolated v2 journal run and its older v1 snapshot counterpart.
    let pool = support::pool().await?;
    let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let schema = legacy_schema(&pool, suffix).await?;
    let workflow_name = format!("compat-{suffix}");
    let run_id = format!("run-{suffix}");
    seed_v2(&pool, &workflow_name, &run_id).await?;
    seed_legacy(
        &pool,
        &schema,
        &workflow_name,
        &run_id,
        "2025-12-31T00:00:00Z",
    )
    .await?;

    // When no version is pinned, v2 materialization wins; explicit versions never fall through.
    let automatic = load_workflow_snapshot(&pool, &schema, &workflow_name, &run_id, None)
        .await?
        .ok_or("v2 snapshot exists")?;
    let v1 = load_workflow_snapshot(&pool, &schema, &workflow_name, &run_id, Some(V1))
        .await?
        .ok_or("v1 snapshot exists")?;
    let v2 = load_workflow_snapshot(&pool, &schema, &workflow_name, &run_id, Some(V2))
        .await?
        .ok_or("v2 snapshot exists")?;
    assert_eq!(
        automatic,
        json!({
            "status":"running",
            "value":{"answer":42},
            "context":{"input":{"status":"success","output":"journal"}}
        })
    );
    assert_eq!(v1, json!({"status":"legacy"}));
    assert_eq!(v2, automatic);
    assert_eq!(
        load_workflow_snapshot(&pool, &schema, "absent", &run_id, Some(V2)).await?,
        None
    );

    // The merged lookup orders by creation time across versions and preserves v2 metadata.
    let newest_v2 =
        get_workflow_run_by_id(&pool, &schema, Some(&run_id), Some(&workflow_name), None)
            .await?
            .ok_or("matching run exists")?;
    assert_eq!(newest_v2["storageVersion"], 2);
    assert_eq!(newest_v2["resourceId"], json!(null));
    assert_eq!(newest_v2["createdAt"], "2026-01-01T00:00:00.000Z");
    assert_eq!(newest_v2["snapshot"], automatic);

    seed_legacy(
        &pool,
        &schema,
        &workflow_name,
        &run_id,
        "2026-02-01T00:00:00Z",
    )
    .await?;
    let newest_v1 = get_workflow_run_by_id(&pool, &schema, Some(""), Some(&workflow_name), None)
        .await?
        .ok_or("workflow's newest run exists")?;
    assert_eq!(newest_v1["snapshot"], json!({"status":"legacy"}));
    assert!(newest_v1.get("storageVersion").is_none());
    let pinned_v1 = get_workflow_run_by_id(
        &pool,
        &schema,
        Some(&run_id),
        Some(&workflow_name),
        Some(V1),
    )
    .await?
    .ok_or("pinned v1 run exists")?;
    assert_eq!(pinned_v1["snapshot"], json!({"status":"legacy"}));
    assert!(pinned_v1.get("storageVersion").is_none());
    let pinned_v2 = get_workflow_run_by_id(
        &pool,
        "missing_legacy_schema",
        Some(&run_id),
        Some(&workflow_name),
        Some(V2),
    )
    .await?
    .ok_or("pinned v2 run exists")?;
    assert_eq!(pinned_v2["storageVersion"], 2);

    sqlx::query(
        "DELETE FROM public.mastra_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(&workflow_name)
    .bind(&run_id)
    .execute(&pool)
    .await?;
    sqlx::query("DELETE FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(&workflow_name)
        .bind(&run_id)
        .execute(&pool)
        .await?;
    sqlx::query(&format!("DROP SCHEMA \"{schema}\" CASCADE"))
        .execute(&pool)
        .await?;
    Ok(())
}
