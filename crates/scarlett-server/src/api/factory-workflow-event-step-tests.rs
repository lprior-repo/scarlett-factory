use super::*;

#[tokio::test]
async fn broker_step_delivery_requires_the_stored_prefix_and_resumes_its_suffix() -> TestResult {
    let (_db, pool, router) = mounted().await?;
    for (kind, index) in [("workflow.step.run", 3), ("workflow.step.end", 2)] {
        seed_running_run(&pool, kind, true).await?;
        for (path, expected) in [(8, StatusCode::CONFLICT), (index, StatusCode::OK)] {
            let body = json!({"event":{
                "id":"step-delivery", "type":kind, "runId":kind, "createdAt":"2026-06-01T12:00:00Z",
                "data":{"workflowId":WORKFLOW,"executionPath":[path],"prevResult":{"status":"success","output":{"step":2}}}
            }});
            let response = router
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method(Method::POST)
                        .uri("/api/workflows/events")
                        .header("host", "localhost")
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))?,
                )
                .await?;
            assert_eq!(response.status(), expected, "{kind}: {path}");
        }
        let header = stored_header(&pool, kind).await?;
        assert_eq!(header["status"], "success");
        assert_eq!(header["stepExecutionPath"], json!(STEP_IDS));
        let output: Value = sqlx::query_scalar("SELECT payload->'output' FROM public.scarlett_workflow_run_entries WHERE workflow_name=$1 AND run_id=$2 AND step_id=$3 ORDER BY seq DESC LIMIT 1")
            .bind(WORKFLOW).bind(kind).bind(STEP_IDS[0]).fetch_one(&pool).await?;
        assert_eq!(output, json!({"step":0}));
    }
    Ok(())
}
