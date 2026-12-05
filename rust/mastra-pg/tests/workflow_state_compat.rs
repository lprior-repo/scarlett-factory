use std::{
    error::Error,
    time::{SystemTime, UNIX_EPOCH},
};

use mastra_pg::{
    WorkflowStorageVersion::{V1, V2},
    workflow_state_compat::{UpdateWorkflowState, WorkflowStateCompatError, update_workflow_state},
};
use serde_json::{Map, json};
use sqlx::PgPool;

mod support;

fn patch(value: serde_json::Value) -> Map<String, serde_json::Value> {
    value.as_object().cloned().unwrap_or_default()
}

async fn create_legacy_schema(
    pool: &PgPool,
    schema: &str,
    snapshot_type: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&format!("CREATE SCHEMA \"{schema}\""))
        .execute(pool)
        .await?;
    sqlx::query(&format!(
        "CREATE TABLE \"{schema}\".mastra_workflow_snapshot (
          workflow_name text NOT NULL, run_id text NOT NULL, \"resourceId\" text,
          snapshot {snapshot_type}, \"createdAt\" timestamptz NOT NULL DEFAULT now(),
          \"updatedAt\" timestamptz NOT NULL DEFAULT now(), \"createdAtZ\" timestamptz,
          \"updatedAtZ\" timestamptz, PRIMARY KEY (workflow_name, run_id))"
    ))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn updates_respect_storage_version_guards_dates_and_missing_runs()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let suffix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let text_schema = format!("workflow_state_text_{suffix}");
    let jsonb_schema = format!("workflow_state_jsonb_{suffix}");
    create_legacy_schema(&pool, &text_schema, "text").await?;
    create_legacy_schema(&pool, &jsonb_schema, "jsonb").await?;
    for (schema, run_id) in [(&text_schema, "text-run"), (&jsonb_schema, "jsonb-run")] {
        let snapshot = json!({"context":{"keep":true},"status":"running","createdAt":"2025-01-02T03:04:05.000Z","updatedAt":"2025-01-02T03:04:06.000Z","other":"original"});
        sqlx::query(&format!(
            "INSERT INTO \"{schema}\".mastra_workflow_snapshot (workflow_name, run_id, snapshot) VALUES ('compat-workflow', $1, $2::{})",
            if schema == &text_schema { "text" } else { "jsonb" }
        )).bind(run_id).bind(snapshot.to_string()).execute(&pool).await?;
    }

    let legacy_patch = patch(json!({"other":"changed","added":7}));
    let text_result = update_workflow_state(
        &pool,
        &text_schema,
        UpdateWorkflowState {
            workflow_name: "compat-workflow",
            run_id: "text-run",
            patch: &legacy_patch,
            expected_status: Some(&["running".to_owned()]),
            storage_version: Some(V1),
        },
        None,
    )
    .await?
    .ok_or("text snapshot missing")?;
    assert_eq!(text_result["createdAt"], "2025-01-02T03:04:05.000Z");
    assert_eq!(text_result["other"], "changed");
    assert_eq!(text_result["added"], 7);
    let jsonb_result = update_workflow_state(
        &pool,
        &jsonb_schema,
        UpdateWorkflowState {
            workflow_name: "compat-workflow",
            run_id: "jsonb-run",
            patch: &legacy_patch,
            expected_status: None,
            storage_version: Some(V1),
        },
        None,
    )
    .await?
    .ok_or("jsonb snapshot missing")?;
    assert_eq!(jsonb_result["updatedAt"], "2025-01-02T03:04:06.000Z");

    let missing = update_workflow_state(
        &pool,
        &text_schema,
        UpdateWorkflowState {
            workflow_name: "compat-workflow",
            run_id: "missing",
            patch: &legacy_patch,
            expected_status: None,
            storage_version: Some(V1),
        },
        None,
    )
    .await?;
    assert_eq!(missing, None);
    let invalid_insert = sqlx::query(&format!(
        "INSERT INTO \"{text_schema}\".mastra_workflow_snapshot (workflow_name, run_id, snapshot) VALUES ('compat-workflow', 'invalid', '{{}}')"
    )).execute(&pool).await?;
    assert_eq!(invalid_insert.rows_affected(), 1);
    let invalid = update_workflow_state(
        &pool,
        &text_schema,
        UpdateWorkflowState {
            workflow_name: "compat-workflow",
            run_id: "invalid",
            patch: &legacy_patch,
            expected_status: None,
            storage_version: Some(V1),
        },
        None,
    )
    .await;
    assert!(matches!(
        invalid,
        Err(WorkflowStateCompatError::InvalidSnapshot { .. })
    ));

    let v2_run = format!("compat-v2-{suffix}");
    let v2_workflow = "compat-workflow-v2";
    sqlx::query(
        r#"INSERT INTO public.mastra_workflow_runs
        (workflow_name, run_id, status, header, "lastSeq", "startStateSeq", "stateShared",
         "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes", "runToken",
         "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
        VALUES ($1, $2, 'running', '{"status":"running","prior":true}'::jsonb, 1, 0, false,
                1, 0, 0, 20, 'compat-token', now(), now(), now(), now())"#,
    )
    .bind(v2_workflow)
    .bind(&v2_run)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.mastra_workflow_run_entries
        (workflow_name, run_id, seq, kind, step_id, payload)
        VALUES ($1, $2, 1, 'state', NULL, '{"kept":"v2"}'::jsonb)"#,
    )
    .bind(v2_workflow)
    .bind(&v2_run)
    .execute(&pool)
    .await?;
    sqlx::query(&format!(
        "INSERT INTO \"{text_schema}\".mastra_workflow_snapshot (workflow_name, run_id, snapshot) VALUES ($1, $2, '{{\"context\":{{}},\"status\":\"legacy\",\"legacyOnly\":true}}')"
    )).bind(v2_workflow).bind(&v2_run).execute(&pool).await?;
    let v2_patch = patch(json!({"status":"completed","newHeaderField":true}));
    let v2_result = update_workflow_state(
        &pool,
        &text_schema,
        UpdateWorkflowState {
            workflow_name: v2_workflow,
            run_id: &v2_run,
            patch: &v2_patch,
            expected_status: Some(&["running".to_owned()]),
            storage_version: Some(V2),
        },
        None,
    )
    .await?
    .ok_or("v2 run missing")?;
    assert_eq!(
        v2_result,
        json!({
            "status":"completed", "prior":true, "newHeaderField":true,
            "value":{"kept":"v2"}, "context":{}
        })
    );
    let legacy_after_v2: serde_json::Value = sqlx::query_scalar(&format!(
        "SELECT snapshot::jsonb FROM \"{text_schema}\".mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2"
    )).bind(v2_workflow).bind(&v2_run).fetch_one(&pool).await?;
    assert_eq!(legacy_after_v2["legacyOnly"], true);

    let stale_patch = patch(json!({"status":"must-not-apply"}));
    let stale = update_workflow_state(
        &pool,
        &text_schema,
        UpdateWorkflowState {
            workflow_name: v2_workflow,
            run_id: &v2_run,
            patch: &stale_patch,
            expected_status: Some(&["running".to_owned()]),
            storage_version: None,
        },
        None,
    )
    .await?;
    assert_eq!(stale, None);
    let header_status: String = sqlx::query_scalar(
        "SELECT header->>'status' FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2"
    ).bind(v2_workflow).bind(&v2_run).fetch_one(&pool).await?;
    assert_eq!(header_status, "completed");
    let legacy_after_stale: serde_json::Value = sqlx::query_scalar(&format!(
        "SELECT snapshot::jsonb FROM \"{text_schema}\".mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2"
    )).bind(v2_workflow).bind(&v2_run).fetch_one(&pool).await?;
    assert_eq!(legacy_after_stale["legacyOnly"], true);

    sqlx::query(
        "DELETE FROM public.mastra_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(v2_workflow)
    .bind(&v2_run)
    .execute(&pool)
    .await?;
    sqlx::query("DELETE FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
        .bind(v2_workflow)
        .bind(&v2_run)
        .execute(&pool)
        .await?;
    sqlx::query(&format!("DROP SCHEMA \"{text_schema}\" CASCADE"))
        .execute(&pool)
        .await?;
    sqlx::query(&format!("DROP SCHEMA \"{jsonb_schema}\" CASCADE"))
        .execute(&pool)
        .await?;
    Ok(())
}
