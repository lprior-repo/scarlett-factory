use super::*;
use scarlett_runtime::pg::workflow_run_checkpoints::{
    WorkflowRunCheckpointRequest, write_workflow_run_checkpoint,
};

async fn seed_counted_run(
    pool: &sqlx::PgPool,
    workflow: &str,
    run_id: &str,
    status: &str,
) -> TestResult {
    let header = json!({
        "runId":run_id,
        "status":status,
        "timestamp":1,
        "activeStepsPath":{},
        "suspendedPaths":{},
        "serializedStepGraph":[]
    });
    let steps =
        serde_json::Map::from_iter([("input".to_owned(), json!({"prompt":"count this run"}))]);
    let state = json!({"fixture":run_id});
    write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: workflow,
            run_id,
            resource_id: None,
            thread_id: None,
            header: &header,
            steps: &steps,
            state: Some(&state),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("workflow run checkpoint was not written")?;
    Ok(())
}

#[tokio::test]
async fn workflow_run_counts_include_active_stored_workflows_and_omit_archived_ones() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let stored_workflow = "mounted-count-stored-workflow";
    let (status, stored) = send(
        &router,
        Method::POST,
        "/api/stored/workflows",
        Some(json!({
            "id": stored_workflow,
            "description": "Workflow run-count acceptance fixture",
            "inputSchema": {"type":"object", "properties":{"prompt":{"type":"string"}}},
            "outputSchema": {"type":"object", "properties":{"text":{"type":"string"}}},
            "graph": [{
                "type":"tool",
                "id":"list-agents",
                "toolId":"list-available-agents",
                "description":"List available agents",
                "inputSchema":{"type":"object"},
                "outputSchema":{"type":"object"}
            }]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["id"], stored_workflow);

    seed_counted_run(
        &fx.pool,
        stored_workflow,
        "mounted-count-stored-running",
        "running",
    )
    .await?;
    seed_counted_run(
        &fx.pool,
        stored_workflow,
        "mounted-count-stored-suspended",
        "suspended",
    )
    .await?;
    seed_counted_run(
        &fx.pool,
        "code-agent-input-processor",
        "mounted-count-running-1",
        "running",
    )
    .await?;
    seed_counted_run(
        &fx.pool,
        "code-agent-input-processor",
        "mounted-count-running-2",
        "running",
    )
    .await?;
    seed_counted_run(
        &fx.pool,
        "code-agent-input-processor",
        "mounted-count-suspended",
        "suspended",
    )
    .await?;
    seed_counted_run(
        &fx.pool,
        "code-agent-input-processor",
        "mounted-count-completed",
        "success",
    )
    .await?;
    seed_counted_run(
        &fx.pool,
        "code-agent-output-processor",
        "mounted-count-output-running",
        "running",
    )
    .await?;

    seed_counted_run(
        &fx.pool,
        "unregistered-workflow",
        "mounted-count-unregistered-running",
        "running",
    )
    .await?;
    let (status, counts) = send(&router, Method::GET, "/api/workflows/run-counts", None).await?;

    assert_eq!(status, StatusCode::OK, "{counts}");
    assert_eq!(
        counts["code-agent-input-processor"],
        json!({"running":2,"suspended":1})
    );
    assert_eq!(
        counts["code-agent-output-processor"],
        json!({"running":1,"suspended":0})
    );
    assert_eq!(counts[stored_workflow], json!({"running":1,"suspended":1}));
    assert!(counts.get("unregistered-workflow").is_none());

    sqlx::query("UPDATE scarlett_workflow_definitions SET status='archived' WHERE id=$1")
        .bind(stored_workflow)
        .execute(&fx.pool)
        .await?;
    let (status, archived_counts) =
        send(&router, Method::GET, "/api/workflows/run-counts", None).await?;
    assert_eq!(status, StatusCode::OK, "{archived_counts}");
    assert!(archived_counts.get(stored_workflow).is_none());
    Ok(())
}
