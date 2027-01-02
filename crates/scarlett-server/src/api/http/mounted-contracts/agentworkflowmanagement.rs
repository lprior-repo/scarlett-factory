use super::*;

const WORKFLOW_ID: &str = "mounted-agent-management-workflow";
const SAVE_PATH: &str = "/api/agents/workflow-builder/tools/save-workflow/execute";
const LIST_PATH: &str = "/api/agents/code-agent/tools/list-workflows/execute";
const GET_PATH: &str = "/api/agents/code-agent/tools/get-workflow/execute";
const DELETE_PATH: &str = "/api/agents/code-agent/tools/delete-workflow/execute";

pub(super) async fn execute_approved_workflow_tool(
    router: &Router,
    path: &str,
    call_id: &str,
    mut payload: Value,
) -> TestResult<(StatusCode, Value)> {
    payload["toolCallId"] = json!(call_id);
    let (status, pending) = send(router, Method::POST, path, Some(payload.clone())).await?;
    if status != StatusCode::ACCEPTED {
        return Ok((status, pending));
    }
    assert_eq!(pending["status"], "requires-approval", "{pending}");
    assert_eq!(pending["toolCallId"], call_id, "{pending}");
    let (agent, _) = path.split_once("/tools/").ok_or("missing agent tool path")?;
    let run_id = pending["runId"].as_str().ok_or("missing approval run ID")?;
    let (status, approved) = send(router, Method::POST, &format!("{agent}/approve-tool-call"),
        Some(json!({"runId":run_id,"toolCallId":call_id}))).await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["accepted"], true);
    send(router, Method::POST, path, Some(payload)).await
}

#[tokio::test]
async fn agent_workflow_tools_read_and_delete_a_saved_definition() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let definition = json!({
        "id": WORKFLOW_ID,
        "description": "Mounted workflow management contract",
        "inputSchema": {"type": "object", "properties": {"prompt": {"type": "string"}}},
        "outputSchema": {"type": "object", "properties": {"answer": {"type": "string"}}},
        "graph": [{"type": "sleep", "id": "pause", "duration": 1}]
    });

    let (status, saved) = execute_approved_workflow_tool(
        &router, SAVE_PATH, "save-definition", json!({"data": definition}),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["id"], WORKFLOW_ID);

    let (status, listed) =
        send(&router, Method::POST, LIST_PATH, Some(json!({"data": {}}))).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["total"], 1);
    assert_eq!(
        listed["workflows"],
        json!([{
            "id": WORKFLOW_ID,
            "description": "Mounted workflow management contract",
            "status": "active"
        }])
    );

    let (status, detail) = send(
        &router,
        Method::POST,
        GET_PATH,
        Some(json!({"data": {"id": WORKFLOW_ID}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["id"], WORKFLOW_ID);
    assert_eq!(
        detail["description"],
        "Mounted workflow management contract"
    );
    assert_eq!(detail["status"], "active");
    assert_eq!(detail["inputSchema"], definition["inputSchema"]);
    assert_eq!(detail["outputSchema"], definition["outputSchema"]);
    assert_eq!(detail["graph"], definition["graph"]);

    let (status, deleted) = execute_approved_workflow_tool(
        &router, DELETE_PATH, "delete-definition", json!({"data": {"id": WORKFLOW_ID}}),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted, json!({"ok": true, "id": WORKFLOW_ID}));

    let (status, listed) =
        send(&router, Method::POST, LIST_PATH, Some(json!({"data": {}}))).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed, json!({"workflows": [], "total": 0}));

    let (status, missing) = send(
        &router,
        Method::POST,
        GET_PATH,
        Some(json!({"data": {"id": WORKFLOW_ID}})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing["error"],
        format!("No workflow with id \"{WORKFLOW_ID}\".")
    );
    Ok(())
}

#[tokio::test]
async fn get_workflow_requires_an_id_and_delete_is_idempotent() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, invalid) =
        send(&router, Method::POST, GET_PATH, Some(json!({"data": {}}))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid["issues"], json!(["data.id: is required"]));

    for call_id in ["delete-missing-first", "delete-missing-again"] {
        let (status, deleted) = execute_approved_workflow_tool(
            &router, DELETE_PATH, call_id, json!({"data": {"id": "never-saved-workflow"}}),
        ).await?;
        assert_eq!(status, StatusCode::OK, "{deleted}");
        assert_eq!(deleted, json!({"ok": true, "id": "never-saved-workflow"}));
    }
    Ok(())
}
