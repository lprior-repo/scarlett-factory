use super::*;

const WORKFLOW_ID: &str = "mounted-agent-management-workflow";
const SAVE_PATH: &str = "/api/agents/workflow-builder/tools/save-workflow/execute";
const LIST_PATH: &str = "/api/agents/code-agent/tools/list-workflows/execute";
const GET_PATH: &str = "/api/agents/code-agent/tools/get-workflow/execute";
const DELETE_PATH: &str = "/api/agents/code-agent/tools/delete-workflow/execute";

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

    let (status, saved) = send(
        &router,
        Method::POST,
        SAVE_PATH,
        Some(json!({"data": definition})),
    )
    .await?;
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

    let (status, deleted) = send(
        &router,
        Method::POST,
        DELETE_PATH,
        Some(json!({"data": {"id": WORKFLOW_ID}})),
    )
    .await?;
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
    assert_eq!(invalid["issues"][0]["field"], "id");

    let (status, deleted) = send(
        &router,
        Method::POST,
        DELETE_PATH,
        Some(json!({"data": {"id": "never-saved-workflow"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted, json!({"ok": true, "id": "never-saved-workflow"}));
    Ok(())
}
