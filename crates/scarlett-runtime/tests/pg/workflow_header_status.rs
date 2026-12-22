use std::error::Error;

use scarlett_runtime::pg::{
    workflow_header_status::load_workflow_run_header,
    workflow_lifecycle::{WorkflowRunResourceScope::Unscoped, load_v2_workflow_run_status},
    workflow_schema::initialize_public_workflow_schema,
};
use serde_json::{Value, json};
use sqlx::PgPool;

#[path = "support/mod.rs"]
mod support;

async fn insert_run(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    status: &str,
    resource_id: Option<&str>,
    state_bytes: Option<i32>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_runs \
         (workflow_name, run_id, status, header, \"lastSeq\", \"startStateSeq\", \
          \"stateShared\", \"stateSeq\", \"statePatchCount\", \"statePatchBytes\", \
          \"stateBytes\", \"runToken\", \"createdAt\", \"updatedAt\", \"resourceId\") \
         VALUES ($1, $2, $3, $4, 7, 2, false, 5, 3, 11, $5, 'token', now(), now(), $6)",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(status)
    .bind(json!({"workflowName": workflow_name, "runId": run_id}))
    .bind(state_bytes)
    .bind(resource_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_snapshot(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    snapshot: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.scarlett_workflow_snapshot \
         (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\") \
         VALUES ($1, $2, $3, now(), now())",
    )
    .bind(workflow_name)
    .bind(run_id)
    .bind(snapshot)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn reads_composite_native_run_headers_and_statuses_without_v1_fallback()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        let shared = "same-run-id";
        insert_run(&pool, "native", shared, "native-status", None, None).await?;
        insert_run(
            &pool,
            "other",
            shared,
            "other-status",
            Some("resource"),
            Some(19),
        )
        .await?;
        insert_snapshot(&pool, "native", shared, json!({"status":"legacy-status"})).await?;
        insert_snapshot(&pool, "legacy", shared, json!({"status":"legacy-only"})).await?;

        assert_eq!(
            load_v2_workflow_run_status(&pool, "native", shared, Unscoped)
                .await?
                .as_deref(),
            Some("native-status")
        );
        assert_eq!(
            load_v2_workflow_run_status(&pool, "other", shared, Unscoped)
                .await?
                .as_deref(),
            Some("other-status")
        );
        for absent in ["legacy", "missing"] {
            assert_eq!(
                load_v2_workflow_run_status(&pool, absent, shared, Unscoped).await?,
                None
            );
            assert_eq!(load_workflow_run_header(&pool, absent, shared).await?, None);
        }
        assert_eq!(
            load_workflow_run_header(&pool, "native", shared).await?,
            Some(json!({
                "header": {"workflowName": "native", "runId": shared},
                "lastSeq": 7,
                "startStateSeq": 2,
                "runToken": "token",
                "stateSeq": 5,
                "statePatchCount": 3,
                "statePatchBytes": 11,
                "stateBytes": null
            }))
        );
        assert_eq!(
            load_workflow_run_header(&pool, "other", shared).await?,
            Some(json!({
                "header": {"workflowName": "other", "runId": shared},
                "lastSeq": 7,
                "startStateSeq": 2,
                "runToken": "token",
                "stateSeq": 5,
                "statePatchCount": 3,
                "statePatchBytes": 11,
                "stateBytes": 19,
                "resourceId": "resource"
            }))
        );
        Ok(())
    })
    .await
}
