use serde_json::{Value, json};

use crate::e2e_support::{Caller, Stack};

fn workflow(id: &str) -> Value {
    json!({
        "id": id,
        "description": "Surface workflow",
        "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]},
        "outputSchema": {"type": "object", "properties": {"greeting": {"type": "string"}}, "required": ["greeting"]},
        "graph": [{"type": "mapping", "id": "format", "mapConfig": json!({"greeting": {"template": "Hello, ${initData.name}!"}}).to_string()}]
    })
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_workflows_save_list_read_and_delete() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = Caller::local();
    let saved = stack.post(&who, "/api/stored/workflows", &workflow("surface-workflow")).await?;
    anyhow::ensure!(saved.status == 200, "{}", saved.text);
    anyhow::ensure!(saved.json["ok"] == true, "{}", saved.text);
    anyhow::ensure!(saved.json["id"] == "surface-workflow", "{}", saved.text);

    let listed = stack.get(&who, "/api/stored/workflows").await?;
    anyhow::ensure!(listed.status == 200, "{}", listed.text);
    anyhow::ensure!(listed.json["workflows"].as_array().is_some_and(|rows| rows.iter().any(|row| row["id"] == "surface-workflow")), "{}", listed.text);
    anyhow::ensure!(listed.json["total"].as_u64().unwrap_or(0) >= 1, "{}", listed.text);

    let read = stack.get(&who, "/api/stored/workflows/surface-workflow").await?;
    anyhow::ensure!(read.status == 200, "{}", read.text);
    anyhow::ensure!(read.json["description"] == "Surface workflow", "{}", read.text);
    anyhow::ensure!(read.json["inputSchema"]["required"] == json!(["name"]), "{}", read.text);
    anyhow::ensure!(read.json["graph"].as_array().is_some_and(|graph| graph.len() == 1), "{}", read.text);

    let missing = stack.get(&who, "/api/stored/workflows/surface-no-workflow").await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);
    anyhow::ensure!(missing.json["error"] == "Dynamic workflow \"surface-no-workflow\" not found", "{}", missing.text);

    let invalid = stack.post(&who, "/api/stored/workflows", &json!({"id": "surface-bad-workflow"})).await?;
    anyhow::ensure!(invalid.status == 400, "{}", invalid.text);
    anyhow::ensure!(invalid.json["error"] == "Invalid request body", "{}", invalid.text);

    let empty_graph = stack.post(&who, "/api/stored/workflows", &json!({
        "id": "surface-empty-workflow",
        "inputSchema": {"type": "object"},
        "outputSchema": {"type": "object"},
        "graph": []
    })).await?;
    anyhow::ensure!(empty_graph.status == 400, "{}", empty_graph.text);

    let refused = stack.post(&Caller::Anonymous, "/api/stored/workflows", &workflow("surface-refused-workflow")).await?;
    anyhow::ensure!(refused.status == 401, "{}", refused.text);

    let removed = stack.delete(&who, "/api/stored/workflows/surface-workflow").await?;
    anyhow::ensure!(removed.status == 200, "{}", removed.text);
    anyhow::ensure!(removed.json["success"] == true, "{}", removed.text);
    anyhow::ensure!(removed.json["message"] == "Workflow surface-workflow deleted", "{}", removed.text);
    let gone = stack.get(&who, "/api/stored/workflows/surface-workflow").await?;
    anyhow::ensure!(gone.status == 404, "{}", gone.text);
    let removed_again = stack.delete(&who, "/api/stored/workflows/surface-workflow").await?;
    anyhow::ensure!(removed_again.status == 404, "{}", removed_again.text);
    Ok(())
}
