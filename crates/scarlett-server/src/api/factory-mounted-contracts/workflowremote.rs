use super::*;

const STEP: &str = "/api/workflows/remote-mapping/runs/worker-run/steps/execute";

async fn prepared(router: &Router) -> TestResult<Value> {
    let definition = json!({
        "id":"remote-mapping",
        "inputSchema":{"type":"object","properties":{"name":{"type":"string"}}},
        "outputSchema":{"type":"object"},
        "graph":[
            {"type":"mapping","id":"first","mapConfig":json!({"answer":{"value":0}}).to_string()},
            {"type":"mapping","id":"second","mapConfig":json!({
                "answer":{"path":"answer","step":"first"},
                "owner":{"requestContextPath":"scarlett__resourceId"},
                "name":{"path":"name","initData":true}
            }).to_string()}
        ]
    });
    let (status, saved) = send(
        router,
        Method::POST,
        "/api/stored/workflows",
        Some(definition),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let (status, created) = send(
        router,
        Method::POST,
        "/api/workflows/remote-mapping/create-run?runId=worker-run",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    Ok(json!({
        "stepId":"second", "executionPath":[1], "stepResults":{
            "first":{"status":"success","output":{"answer":42}}, "input":{"name":"Ada"}
        }, "state":{}, "requestContext":{"scarlett__resourceId":"other"},
        "input":{"name":"not initial"}, "format":"vnext", "perStep":true
    }))
}

#[tokio::test]
async fn remote_step_executes_only_selected_mapping_under_server_identity() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let mut body = prepared(&router).await?;
    let (status, result) = send(&router, Method::POST, STEP, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(
        result["output"],
        json!({"answer":42,"owner":"local","name":"Ada"})
    );
    assert_eq!(result["input"], body["input"]);
    body["stepResults"].as_object_mut().unwrap().remove("first");
    let (status, failure) = send(&router, Method::POST, STEP, Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{failure}");
    assert_eq!(failure["status"], "failed");
    assert!(
        failure["error"]["message"]
            .as_str()
            .is_some_and(|s| s.contains("No referenced step")),
        "{failure}"
    );
    let pending: String = sqlx::query_scalar(
        "SELECT status FROM public.scarlett_workflow_runs WHERE run_id = 'worker-run'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(pending, "pending");
    Ok(())
}

#[tokio::test]
async fn remote_step_rejects_mismatched_paths_missing_runs_and_forged_ownership() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let body = prepared(&router).await?;
    for (field, value) in [
        ("stepId", json!("first")),
        ("executionPath", json!([-1])),
        ("executionPath", json!([2])),
        ("storageVersion", json!(3)),
        (
            "parentWorkflow",
            json!({"workflowId":"parent","runId":"p","executionPath":[-1]}),
        ),
    ] {
        let mut bad = body.clone();
        bad[field] = value;
        let (status, error) = send(&router, Method::POST, STEP, Some(bad)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["error"], "Invalid request body");
    }
    let (status, error) = send(
        &router,
        Method::POST,
        &STEP.replace("worker-run", "missing"),
        Some(body.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    assert_eq!(error["error"], "Workflow run not found");
    sqlx::query(
        "UPDATE public.scarlett_workflow_runs SET \"resourceId\"='other' WHERE run_id='worker-run'",
    )
    .execute(&fx.pool)
    .await?;
    let (status, error) = send(&router, Method::POST, STEP, Some(body)).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{error}");
    assert_eq!(error["error"], "Workflow run access denied");
    Ok(())
}

#[tokio::test]
async fn remote_step_runs_the_registered_processor_from_its_checkpoint() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let root = "/api/workflows/code-agent-output-processor";
    let (status, created) = send(
        &router,
        Method::POST,
        &format!("{root}/create-run?runId=remote-processor"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, result) = send(&router, Method::POST, &format!("{root}/runs/remote-processor/steps/execute"), Some(json!({
        "stepId":"processor:factory-reply-credential", "executionPath":[1], "requestContext":{},
        "stepResults":{}, "state":{}, "input":{"phase":"outputStep","messages":[],"stepNumber":17}
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], "success", "{result}");
    assert_eq!(result["output"]["stepNumber"], 17);
    assert_eq!(result["output"]["messageList"]["messages"], json!([]));
    Ok(())
}
