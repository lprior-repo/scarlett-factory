use super::*;

const WORKFLOW: &str = "code-agent-output-processor";
const ROOT: &str = "/api/workflows/code-agent-output-processor";
const REPLY: &str = "processor:factory-reply-credential";

async fn completed_output_run(router: &Router, run_id: &str) -> TestResult<Value> {
    let (status, started) = send(
        router,
        Method::POST,
        &format!("{ROOT}/start-async?runId={run_id}"),
        Some(json!({"inputData":{"phase":"outputStep","messages":[],"stepNumber":37}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["runId"], run_id);
    assert_eq!(started["status"], "success");
    assert_eq!(started["result"]["stepNumber"], 37);
    Ok(started)
}

#[tokio::test]
async fn mounted_workflow_time_travel_routes_replay_and_persist_processor_output() -> TestResult {
    let fx = fixture().await?;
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
    assert_eq!(ack, json!({"message":"Workflow run time travel started"}));
    let acknowledged_path: Value = sqlx::query_scalar(
        "SELECT header -> 'stepExecutionPath' FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        acknowledged_path,
        json!(["processor:cyber-refusal-handler", REPLY])
    );
    let (status, detail) =
        send(&router, Method::GET, &format!("{ROOT}/runs/{run_id}"), None).await?;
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

    let run_id = "history-mounted-async";
    let started = completed_output_run(&router, run_id).await?;
    let (status, result) = send(
        &router,
        Method::POST,
        &format!("{ROOT}/time-travel-async?runId={run_id}"),
        Some(json!({"step":REPLY})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["runId"], run_id);
    assert_eq!(result["status"], "success");
    assert_eq!(
        result["stepExecutionPath"],
        json!(["processor:cyber-refusal-handler", REPLY])
    );
    assert_eq!(result["result"]["stepNumber"], 37);
    assert_eq!(
        result["steps"]["processor:cyber-refusal-handler"],
        started["steps"]["processor:cyber-refusal-handler"]
    );
    assert_eq!(result["steps"][REPLY]["output"]["stepNumber"], 37);
    let persisted_path: Value = sqlx::query_scalar(
        "SELECT header -> 'stepExecutionPath' FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted_path, result["stepExecutionPath"]);
    let (status, detail) =
        send(&router, Method::GET, &format!("{ROOT}/runs/{run_id}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["result"], result["result"]);

    let run_id = "history-mounted-stream";
    let started = completed_output_run(&router, run_id).await?;
    let (status, _, bytes) = raw(
        &router,
        Method::POST,
        &format!("{ROOT}/time-travel-stream?runId={run_id}"),
        Some(json!({"step":[REPLY]})),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let stream = String::from_utf8(bytes.to_vec())?;
    let events = stream
        .split('\u{1e}')
        .filter(|frame| !frame.trim().is_empty())
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(events.len(), 4, "{events:?}");
    assert_eq!(events[0]["type"], "workflow-start");
    assert_eq!(events[0]["runId"], run_id);
    assert_eq!(events[1]["type"], "workflow-step-start");
    assert_eq!(events[1]["payload"]["id"], REPLY);
    assert_eq!(events[2]["type"], "workflow-step-result");
    assert_eq!(events[2]["payload"]["id"], REPLY);
    assert_eq!(events[2]["payload"]["status"], "success");
    assert_eq!(events[2]["payload"]["output"]["stepNumber"], 37);
    assert_eq!(
        events[2]["payload"]["stepCallId"],
        events[1]["payload"]["stepCallId"]
    );
    assert_eq!(events[3]["type"], "workflow-finish");
    assert_eq!(events[3]["payload"]["workflowStatus"], "success");
    assert_eq!(
        events[3]["payload"]["finalWorkflowResult"]["stepNumber"],
        37
    );
    let (status, detail) =
        send(&router, Method::GET, &format!("{ROOT}/runs/{run_id}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["workflowName"], WORKFLOW);
    assert_eq!(detail["result"]["stepNumber"], 37);
    assert_eq!(
        detail["steps"]["processor:cyber-refusal-handler"],
        started["steps"]["processor:cyber-refusal-handler"]
    );
    assert_eq!(detail["steps"][REPLY]["output"]["stepNumber"], 37);
    let streamed_path: Value = sqlx::query_scalar(
        "SELECT header -> 'stepExecutionPath' FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        streamed_path,
        json!(["processor:cyber-refusal-handler", REPLY])
    );
    Ok(())
}
