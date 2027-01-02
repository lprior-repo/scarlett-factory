use serde_json::{Value, json};

use crate::e2e_support::{Caller, Stack};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn processor_catalog_details_and_execution() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = Caller::local();

    let catalog = stack.get(&who, "/api/processors").await?;
    anyhow::ensure!(catalog.status == 200, "{}", catalog.text);
    anyhow::ensure!(catalog.json["plan-rejection-abort"]["id"] == "plan-rejection-abort", "{}", catalog.text);
    anyhow::ensure!(catalog.json["plan-rejection-abort"]["phases"] == json!(["inputStep"]), "{}", catalog.text);

    let detail = stack.get(&who, "/api/processors/plan-rejection-abort").await?;
    anyhow::ensure!(detail.status == 200, "{}", detail.text);
    anyhow::ensure!(detail.json["id"] == "plan-rejection-abort", "{}", detail.text);
    anyhow::ensure!(detail.json["phases"] == json!(["inputStep"]), "{}", detail.text);

    let missing = stack.get(&who, "/api/processors/surface-no-processor").await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);
    anyhow::ensure!(missing.json["error"] == "Processor not found", "{}", missing.text);

    let messages = json!([{"role": "user", "content": "Review this patch."}]);
    let executed = stack
        .post(
            &who,
            "/api/processors/plan-rejection-abort/execute",
            &json!({"phase": "inputStep", "messages": messages}),
        )
        .await?;
    anyhow::ensure!(executed.status == 200, "{}", executed.text);
    anyhow::ensure!(executed.json["success"] == true, "{}", executed.text);
    anyhow::ensure!(executed.json["phase"] == "inputStep", "{}", executed.text);
    anyhow::ensure!(executed.json["messages"] == messages, "{}", executed.text);
    anyhow::ensure!(executed.json["messageList"]["messages"] == messages, "{}", executed.text);

    let unsupported = stack
        .post(
            &who,
            "/api/processors/plan-rejection-abort/execute",
            &json!({"phase": "input", "messages": messages}),
        )
        .await?;
    anyhow::ensure!(unsupported.status == 400, "{}", unsupported.text);
    anyhow::ensure!(
        unsupported.json["error"] == "Processor does not support input phase",
        "{}",
        unsupported.text
    );

    let direct_llm = stack
        .post(
            &who,
            "/api/processors/plan-rejection-abort/execute",
            &json!({"phase": "llmRequest", "messages": messages}),
        )
        .await?;
    anyhow::ensure!(direct_llm.status == 400, "{}", direct_llm.text);

    let invalid = stack
        .post(
            &who,
            "/api/processors/plan-rejection-abort/execute",
            &json!({"phase": "inputStep", "messages": [{"role": "developer", "content": "forbidden role"}]}),
        )
        .await?;
    anyhow::ensure!(invalid.status == 400, "{}", invalid.text);
    anyhow::ensure!(invalid.json["error"] == "Invalid request body", "{}", invalid.text);

    let missing_execute = stack
        .post(
            &who,
            "/api/processors/surface-no-processor/execute",
            &json!({"phase": "inputStep", "messages": messages}),
        )
        .await?;
    anyhow::ensure!(missing_execute.status == 404, "{}", missing_execute.text);
    anyhow::ensure!(missing_execute.json["error"] == "Processor not found", "{}", missing_execute.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn global_tools_list_detail_execute_and_reject_malformed_input() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = Caller::local();

    let tools = stack.get(&who, "/api/tools").await?;
    anyhow::ensure!(tools.status == 200, "{}", tools.text);
    anyhow::ensure!(tools.json["view"]["id"] == "view", "{}", tools.text);
    anyhow::ensure!(
        tools.json["list-available-workflows"]["id"] == "list-available-workflows",
        "{}",
        tools.text
    );

    let detail = stack.get(&who, "/api/tools/view").await?;
    anyhow::ensure!(detail.status == 200, "{}", detail.text);
    anyhow::ensure!(detail.json["id"] == "view", "{}", detail.text);
    let schema: Value = serde_json::from_str(
        detail.json["inputSchema"].as_str().ok_or_else(|| anyhow::anyhow!("missing inputSchema"))?,
    )?;
    anyhow::ensure!(schema["json"]["properties"]["path"]["type"] == "string", "{schema}");

    let missing = stack.get(&who, "/api/tools/surface-no-tool").await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);

    let executed = stack
        .post(&who, "/api/tools/list-available-workflows/execute", &json!({"data": {}}))
        .await?;
    anyhow::ensure!(executed.status == 200, "{}", executed.text);
    anyhow::ensure!(
        executed.json["workflows"]
            == json!([{"id": "code-agent-input-processor"}, {"id": "code-agent-output-processor"}]),
        "{}",
        executed.text
    );

    let missing_data = stack
        .post(&who, "/api/tools/list-available-workflows/execute", &json!({}))
        .await?;
    anyhow::ensure!(missing_data.status == 400, "{}", missing_data.text);
    anyhow::ensure!(missing_data.json["issues"][0]["field"] == "data", "{}", missing_data.text);
    anyhow::ensure!(
        missing_data.json["issues"][0]["message"] == "data is required",
        "{}",
        missing_data.text
    );

    let wrong_data = stack
        .post(&who, "/api/tools/list-available-workflows/execute", &json!({"data": false}))
        .await?;
    anyhow::ensure!(wrong_data.status == 400, "{}", wrong_data.text);
    anyhow::ensure!(wrong_data.json["error"] == "Argument \"data\" is required", "{}", wrong_data.text);

    let invalid_root = stack
        .post(&who, "/api/tools/list-available-workflows/execute", &json!([]))
        .await?;
    anyhow::ensure!(invalid_root.status == 400, "{}", invalid_root.text);
    anyhow::ensure!(invalid_root.json["issues"][0]["field"] == "root", "{}", invalid_root.text);
    Ok(())
}
