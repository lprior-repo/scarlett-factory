use std::error::Error;

use scarlett_runtime::pg::{
    workflow_header_status::load_workflow_run_header,
    workflow_header_writes::update_workflow_run_header,
    workflow_lifecycle::{WorkflowRunResourceScope::Unscoped, load_v2_workflow_run_status},
    workflow_run_checkpoints::{WorkflowRunCheckpointRequest, write_workflow_run_checkpoint},
    workflow_schema::initialize_public_workflow_schema,
    workflow_snapshot_compat::read_v2_workflow_run_detail,
};
use serde_json::{Map, Value, json};

#[path = "support/mod.rs"]
mod support;

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn native_header_update_honors_compare_and_set_without_rewriting_run_state()
-> Result<(), Box<dyn Error>> {
    support::with_scratch_database("", |pool| async move {
        initialize_public_workflow_schema(&pool).await?;
        let (workflow, run) = ("native-state", "run");
        let stored_state = json!({"keep":"state"});
        let stored_step = json!({"status":"success","output":7});
        write_workflow_run_checkpoint(
            &pool,
            WorkflowRunCheckpointRequest {
                workflow_name: workflow,
                run_id: run,
                resource_id: Some("resource"),
                thread_id: None,
                header: &json!({"status":"running", "prior":true}),
                steps: &Map::from_iter([("step".to_owned(), stored_step.clone())]),
                state: Some(&stored_state),
                state_base: None,
                state_patch: None,
                expected_status: None,
                fence: None,
            },
        )
        .await?
        .ok_or("native checkpoint missing")?;
        let before = load_workflow_run_header(&pool, workflow, run)
            .await?
            .ok_or("native header missing")?;
        let older_data = json!({"status":"running","context":{"legacyOnly":true}});
        for key in [run, "legacy-only"] {
            sqlx::query(
                "INSERT INTO public.scarlett_workflow_snapshot (workflow_name, run_id, snapshot, \"createdAt\", \"updatedAt\") VALUES ($1, $2, $3, NOW(), NOW())",
            )
            .bind(workflow)
            .bind(key)
            .bind(&older_data)
            .execute(&pool)
            .await?;
        }
        let patch = Map::from_iter([
            ("status".to_owned(), json!("success")),
            ("newHeaderField".to_owned(), Value::Bool(true)),
        ]);
        assert!(update_workflow_run_header(&pool, workflow, run, &patch, Some(&["running"]), None).await?.is_some());
        let stale = Map::from_iter([("status".to_owned(), json!("failed"))]);
        for key in [run, "legacy-only"] {
            assert!(update_workflow_run_header(&pool, workflow, key, &stale, Some(&["running"]), None).await?.is_none());
            let older_after: Value = sqlx::query_scalar(
                "SELECT snapshot FROM public.scarlett_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2",
            )
            .bind(workflow)
            .bind(key)
            .fetch_one(&pool)
            .await?;
            assert_eq!(older_after, older_data);
        }
        assert_eq!(load_v2_workflow_run_status(&pool, workflow, run, Unscoped).await?.as_deref(), Some("success"));
        let after = load_workflow_run_header(&pool, workflow, run)
            .await?
            .ok_or("updated native header missing")?;
        for field in ["lastSeq", "startStateSeq", "runToken", "stateSeq", "statePatchCount", "statePatchBytes", "stateBytes", "resourceId"] {
            assert_eq!(after.get(field), before.get(field), "{field} changed");
        }
        let stored = read_v2_workflow_run_detail(&pool, workflow, run)
            .await?
            .ok_or("updated native detail missing")?;
        assert_eq!(stored.snapshot, json!({
            "status":"success", "prior":true, "newHeaderField":true,
            "context":{"step":stored_step}, "value":stored_state
        }));
        Ok(())
    })
    .await
}
