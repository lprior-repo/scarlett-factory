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
async fn workflow_run_counts_report_running_and_suspended_runs_by_registered_workflow() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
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
    assert!(counts.get("unregistered-workflow").is_none());
    Ok(())
}
