use serde_json::json;

use crate::e2e_support::{Caller, Stack};

fn dynamic_workflow(id: &str) -> serde_json::Value {
    json!({
        "id": id,
        "description": "Stored runtime surface workflow",
        "inputSchema": {"type":"object","properties":{"name":{"type":"string"}},"required":["name"]},
        "outputSchema": {"type":"object","properties":{"greeting":{"type":"string"}},"required":["greeting"]},
        "graph": [{"type":"mapping","id":"format","mapConfig":json!({"greeting":{"template":"Hello, ${initData.name}!"}}).to_string()}]
    })
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn saved_workflows_appear_in_the_runtime_catalog_and_runs()
-> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let saved = stack
        .post(
            &Caller::local(),
            "/api/stored/workflows",
            &dynamic_workflow("surface-runtime-flow"),
        )
        .await?;
    anyhow::ensure!(saved.status == 200, "save: {} {}", saved.status, saved.text);
    anyhow::ensure!(
        saved.json["ok"] == true && saved.json["id"] == "surface-runtime-flow",
        "save body: {}",
        saved.text
    );
    let listed = stack.get(&Caller::local(), "/api/workflows").await?;
    anyhow::ensure!(listed.status == 200, "list: {} {}", listed.status, listed.text);
    let entry = listed.json["surface-runtime-flow"].clone();
    anyhow::ensure!(
        entry["origin"] == "dynamic" && entry["name"].is_string() && entry["description"].is_string(),
        "catalog entry: {}",
        entry
    );
    anyhow::ensure!(
        entry["stepGraph"].is_array() && entry["steps"].is_object() && entry["allSteps"].is_object(),
        "graph fields: {}",
        entry
    );
    let input_schema: serde_json::Value = serde_json::from_str(entry["inputSchema"].as_str().unwrap_or_default())?;
    anyhow::ensure!(input_schema["properties"]["name"]["type"] == "string", "inputSchema: {input_schema}");
    let detail = stack.get(&Caller::local(), "/api/workflows/surface-runtime-flow").await?;
    anyhow::ensure!(detail.status == 200 && detail.json["origin"] == "dynamic", "detail: {} {}", detail.status, detail.text);
    let missing = stack.get(&Caller::local(), "/api/workflows/surface-no-flow").await?;
    anyhow::ensure!(missing.status == 404, "missing workflow: {} {}", missing.status, missing.text);
    let counts = stack.get(&Caller::local(), "/api/workflows/run-counts").await?;
    anyhow::ensure!(
        counts.status == 200 && counts.json["surface-runtime-flow"]["running"] == 0 && counts.json["surface-runtime-flow"]["suspended"] == 0,
        "run counts: {} {}",
        counts.status,
        counts.text
    );
    let denied = stack.get(&Caller::Anonymous, "/api/workflows").await?;
    anyhow::ensure!(denied.status == 401, "anonymous catalog: {} {}", denied.status, denied.text);
    let run_id = "surface-runtime-run";
    let ignored_input = stack
        .post(
            &Caller::local(),
            "/api/workflows/surface-runtime-flow/create-run?runId=surface-runtime-bad",
            &json!({"inputData":{}}),
        )
        .await?;
    anyhow::ensure!(
        ignored_input.status == 200 && ignored_input.json["runId"] == "surface-runtime-bad",
        "create-run ignores inputData: {} {}",
        ignored_input.status,
        ignored_input.text
    );
    let created = stack
        .post(
            &Caller::local(),
            &format!("/api/workflows/surface-runtime-flow/create-run?runId={run_id}"),
            &json!({}),
        )
        .await?;
    anyhow::ensure!(created.status == 200 && created.json["runId"] == run_id, "create run: {} {}", created.status, created.text);
    let counts = stack.get(&Caller::local(), "/api/workflows/run-counts").await?;
    anyhow::ensure!(
        counts.json["surface-runtime-flow"]["running"] == 0,
        "prepared runs are not running: {}",
        counts.text
    );
    let run = stack.get(&Caller::local(), &format!("/api/workflows/surface-runtime-flow/runs/{run_id}")).await?;
    anyhow::ensure!(run.status == 200 && run.json["status"] == "pending", "run detail: {} {}", run.status, run.text);
    anyhow::ensure!(run.json["runId"] == run_id, "run id: {}", run.text);
    let removed = stack.delete(&Caller::local(), &format!("/api/workflows/surface-runtime-flow/runs/{run_id}")).await?;
    anyhow::ensure!(removed.status == 200, "delete run: {} {}", removed.status, removed.text);
    let removed_again = stack.delete(&Caller::local(), &format!("/api/workflows/surface-runtime-flow/runs/{run_id}")).await?;
    anyhow::ensure!(removed_again.status == 404, "missing run delete: {} {}", removed_again.status, removed_again.text);
    let gone = stack.get(&Caller::local(), &format!("/api/workflows/surface-runtime-flow/runs/{run_id}")).await?;
    anyhow::ensure!(gone.status == 404, "deleted run detail: {} {}", gone.status, gone.text);
    Ok(())
}
