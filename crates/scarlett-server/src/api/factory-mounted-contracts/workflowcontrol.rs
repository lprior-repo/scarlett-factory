use super::*;

const WORKFLOW: &str = "code-agent-input-processor";
const WORKFLOW_PATH: &str = "/api/workflows/code-agent-input-processor";
const STEP_IDS: [&str; 9] = [
    "processor:task-state",
    "processor:goal-state",
    "processor:factory-environment",
    "processor:factory-sessions",
    "processor:factory-phase",
    "processor:factory-work-item",
    "processor:plan-rejection-abort",
    "processor:agents-md-injector",
    "processor:mastracode-account-start-notice",
];

#[tokio::test]
async fn legacy_observe_stream_replays_committed_workflow_events() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let run_id = "mounted-legacy-observe-stream";
    let input = json!({
        "phase":"input",
        "messages":[],
        "systemMessages":[{"role":"system","content":"legacy observation payload"}]
    });
    let (status, started) = send(
        &router,
        Method::POST,
        &format!("{WORKFLOW_PATH}/start-async?runId={run_id}"),
        Some(json!({"inputData":input})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["status"], "success");

    let (status, _, bytes) = raw(
        &router,
        Method::POST,
        &format!("{WORKFLOW_PATH}/observe-stream-legacy?runId={run_id}"),
        None,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let events = bytes
        .split(|byte| *byte == 0x1e)
        .filter(|event| !event.is_empty())
        .map(serde_json::from_slice::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        events.first().map(|event| event["type"].as_str()),
        Some(Some("start"))
    );
    assert_eq!(
        events
            .first()
            .and_then(|event| event["payload"]["runId"].as_str()),
        Some(run_id)
    );
    let step_result = events
        .iter()
        .find(|event| event["type"] == "step-result" && event["payload"]["id"] == STEP_IDS[0])
        .ok_or("legacy observation omitted the committed task-state result")?;
    assert_eq!(step_result["payload"]["status"], "success");
    assert_eq!(step_result["payload"]["output"]["phase"], "input");
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "step-finish" && event["payload"]["id"] == STEP_IDS[0])
    );
    assert_eq!(
        events.last().map(|event| event["type"].as_str()),
        Some(Some("finish"))
    );
    assert_eq!(
        events
            .last()
            .and_then(|event| event["payload"]["runId"].as_str()),
        Some(run_id)
    );
    Ok(())
}

#[tokio::test]
async fn restart_replays_only_the_unfinished_suffix_and_persists_success() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let run_id = "mounted-workflow-restart-suffix";
    let completed = 3_usize;
    let input = json!({"phase":"input","messages":[],"systemMessages":[]});
    let mut steps = serde_json::Map::new();
    steps.insert("input".to_owned(), input.clone());
    for (index, id) in STEP_IDS.iter().take(completed).enumerate() {
        steps.insert(
            (*id).to_owned(),
            json!({
                "status":"success",
                "output":{"checkpointedStep":index},
                "startedAt":1000_i64 + index as i64,
                "endedAt":2000_i64 + index as i64
            }),
        );
    }
    let graph = STEP_IDS
        .iter()
        .map(
            |id| json!({"type":"step","step":{"id":id,"component":"PROCESSOR","canSuspend":false}}),
        )
        .collect::<Vec<_>>();
    let header = json!({
        "runId":run_id,
        "status":"running",
        "timestamp":0,
        "serializedStepGraph":graph,
        "stepExecutionPath":STEP_IDS.iter().take(completed).collect::<Vec<_>>(),
        "activeStepsPath":{},
        "activePaths":[completed as i64 - 1],
        "suspendedPaths":{},
        "waitingPaths":{},
        "resumeLabels":{},
        "__scarlettNativeProcessor":true
    });
    scarlett_runtime::pg::workflow_run_checkpoints::write_workflow_run_checkpoint(
        &fx.pool,
        scarlett_runtime::pg::workflow_run_checkpoints::WorkflowRunCheckpointRequest {
            workflow_name: WORKFLOW,
            run_id,
            resource_id: None,
            thread_id: None,
            header: &header,
            steps: &steps,
            state: Some(&json!({"restartFixture":true})),
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("running checkpoint was not written")?;

    let (status, restarted) = send(
        &router,
        Method::POST,
        &format!("{WORKFLOW_PATH}/restart?runId={run_id}"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{restarted}");
    assert_eq!(restarted, json!({"message":"Workflow run restarted"}));

    let (status, detail) = send(
        &router,
        Method::GET,
        &format!("{WORKFLOW_PATH}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], "success");
    assert_eq!(detail["payload"], input);
    let persisted_path: Value = sqlx::query_scalar(
        "SELECT header -> 'stepExecutionPath' FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted_path, json!(STEP_IDS));
    assert_eq!(
        detail["steps"][STEP_IDS[0]]["output"],
        json!({"checkpointedStep":0})
    );
    assert_eq!(
        detail["steps"][STEP_IDS[1]]["output"],
        json!({"checkpointedStep":1})
    );
    assert_eq!(
        detail["steps"][STEP_IDS[2]]["output"],
        json!({"checkpointedStep":2})
    );
    let checkpointed_times: Value = sqlx::query_scalar(
        "SELECT jsonb_agg(payload -> 'startedAt' ORDER BY seq) FROM public.mastra_workflow_run_entries WHERE workflow_name = $1 AND run_id = $2 AND kind = 'step' AND step_id = ANY($3)",
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .bind(&STEP_IDS[..completed])
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(checkpointed_times, json!([1000, 1001, 1002]));
    assert_eq!(detail["steps"][STEP_IDS[8]]["status"], "success");
    assert_eq!(detail["result"]["phase"], "input");
    Ok(())
}
