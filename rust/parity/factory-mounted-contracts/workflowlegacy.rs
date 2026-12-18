use super::*;

const INPUT: &str = "/api/workflows/code-agent-input-processor";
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
async fn legacy_stream_replays_committed_checkpoint_in_legacy_event_shape() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let run_id = "mounted-legacy-stream-checkpoint";
    let input = json!({
        "phase":"input",
        "messages":[],
        "systemMessages":[{"role":"system","content":"persisted legacy stream payload"}]
    });
    let (status, started) = send(
        &router,
        Method::POST,
        &format!("{INPUT}/start-async?runId={run_id}"),
        Some(json!({"inputData":input})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    assert_eq!(started["status"], "success");
    assert_eq!(started["input"], input);

    let (status, checkpoint) = send(
        &router,
        Method::GET,
        &format!("{INPUT}/runs/{run_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{checkpoint}");
    assert_eq!(checkpoint["status"], "success");
    assert_eq!(checkpoint["steps"][STEP_IDS[0]]["status"], "success");

    let (status, _, bytes) = raw(
        &router,
        Method::POST,
        &format!("{INPUT}/stream-legacy?runId={run_id}"),
        Some(json!({})),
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
    assert_eq!(events[0]["payload"]["runId"], run_id);
    for (event_type, id) in [
        ("step-start", STEP_IDS[0]),
        ("step-result", STEP_IDS[0]),
        ("step-finish", STEP_IDS[0]),
    ] {
        assert!(
            events
                .iter()
                .any(|event| event["type"] == event_type && event["payload"]["id"] == id),
            "legacy replay omitted {event_type} for {id}: {events:?}"
        );
    }
    let result = events
        .iter()
        .find(|event| event["type"] == "step-result" && event["payload"]["id"] == STEP_IDS[0])
        .ok_or("legacy replay omitted persisted first-step result")?;
    assert_eq!(result["payload"]["status"], "success");
    assert_eq!(
        result["payload"]["output"],
        checkpoint["steps"][STEP_IDS[0]]["output"]
    );
    assert_eq!(result["payload"]["output"]["phase"], "input");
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
