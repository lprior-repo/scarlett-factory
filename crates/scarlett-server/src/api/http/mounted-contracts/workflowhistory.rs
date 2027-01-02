use super::*;

const WORKFLOW: &str = "code-agent-output-processor";
const ROOT: &str = "/api/workflows/code-agent-output-processor";
const REPLY: &str = "processor:factory-reply-credential";

async fn completed_output_run(router: &Router, run_id: &str) -> TestResult<Value> {
    for (action, body) in [
        ("create-run", json!({})),
        (
            "start",
            json!({"inputData":{"phase":"outputStep","messages":[],"stepNumber":37}}),
        ),
    ] {
        let (status, reply) = send(
            router,
            Method::POST,
            &format!("{ROOT}/{action}?runId={run_id}"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{reply}");
    }
    let (status, started) =
        send(router, Method::GET, &format!("{ROOT}/runs/{run_id}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["runId"], run_id);
    assert_eq!(started["status"], "success");
    assert_eq!(started["result"]["stepNumber"], 37);
    Ok(started)
}

#[tokio::test]
async fn mounted_workflow_time_travel_routes_replay_and_persist_processor_output() -> TestResult {
    let fx = fixture().await?;
    scarlett_runtime::pg::workflow_schema::initialize_public_workflow_schema(&fx.pool).await?;
    let router = router_for(&fx).await?;

    let run_id = "history-mounted-ack";
    let started = completed_output_run(&router, run_id).await?;
    let (status, ack) = send(
        &router,
        Method::POST,
        &format!("{ROOT}/time-travel?runId={run_id}"),
        Some(json!({"step":REPLY})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ack}");
    assert_eq!(ack["message"], "Workflow run time travel started");
    let fork_id = ack["runId"].as_str().ok_or("missing time-travel fork ID")?;
    uuid::Uuid::parse_str(fork_id)?;
    assert_ne!(fork_id, run_id);
    let (status, source) = send(&router, Method::GET, &format!("{ROOT}/runs/{run_id}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{source}");
    assert_eq!(source, started);
    let acknowledged_path: Value = sqlx::query_scalar(
        "SELECT header -> 'stepExecutionPath' FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(WORKFLOW)
    .bind(fork_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        acknowledged_path,
        json!(["processor:cyber-refusal-handler", REPLY])
    );
    let (status, detail) =
        send(&router, Method::GET, &format!("{ROOT}/runs/{fork_id}"), None).await?;
    assert_eq!(detail["runId"], fork_id);
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["result"]["stepNumber"], 37);
    assert_eq!(detail["result"]["messageList"]["messages"], json!([]));
    assert_eq!(
        detail["steps"]["processor:cyber-refusal-handler"],
        started["steps"]["processor:cyber-refusal-handler"]
    );
    assert_eq!(detail["steps"][REPLY]["status"], "success");
    assert_eq!(detail["steps"][REPLY]["output"]["stepNumber"], 37);
    Ok(())
}
