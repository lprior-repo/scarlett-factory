use serde_json::{Value, json};

use crate::e2e_support::{Caller, Stack};

async fn member(stack: &Stack, name: &str) -> anyhow::Result<Caller> {
    let project = stack.project(name).await?;
    let token = stack.token(&[project]).await?;
    Ok(Caller::token(&token, project))
}

fn workspace(id: &str) -> Value {
    json!({"id": id, "name": "Surface Workspace", "description": "first", "metadata": {"team": "surface"}})
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_workspaces_cover_crud_and_validation() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = member(&stack, "surface-workspaces").await?;
    let created = stack.post(&who, "/api/stored/workspaces", &workspace("surface-workspace")).await?;
    anyhow::ensure!(created.status == 200, "{}", created.text);
    anyhow::ensure!(created.json["id"] == "surface-workspace", "{}", created.text);
    anyhow::ensure!(created.json["name"] == "Surface Workspace", "{}", created.text);
    anyhow::ensure!(created.json["description"] == "first", "{}", created.text);

    let listed = stack.get(&who, "/api/stored/workspaces").await?;
    anyhow::ensure!(listed.status == 200, "{}", listed.text);
    anyhow::ensure!(listed.json["workspaces"].as_array().is_some_and(|rows| rows.iter().any(|row| row["id"] == "surface-workspace" && row["description"] == "first")), "{}", listed.text);
    anyhow::ensure!(listed.json["total"].as_u64().unwrap_or(0) >= 1, "{}", listed.text);
    anyhow::ensure!(listed.json["perPage"].is_number(), "{}", listed.text);

    let read = stack.get(&who, "/api/stored/workspaces/surface-workspace").await?;
    anyhow::ensure!(read.status == 200, "{}", read.text);
    anyhow::ensure!(read.json["metadata"]["team"] == "surface", "{}", read.text);

    let patched = stack.call(&who, "PATCH", "/api/stored/workspaces/surface-workspace", Some(&json!({"description": "second"}))).await?;
    anyhow::ensure!(patched.status == 200, "{}", patched.text);
    let reread = stack.get(&who, "/api/stored/workspaces/surface-workspace").await?;
    anyhow::ensure!(reread.json["description"] == "second", "{}", reread.text);
    anyhow::ensure!(reread.json["name"] == "Surface Workspace", "{}", reread.text);

    let missing = stack.get(&who, "/api/stored/workspaces/surface-no-workspace").await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);
    anyhow::ensure!(missing.json["error"] == "Stored workspace with id surface-no-workspace not found", "{}", missing.text);

    let duplicate = stack.post(&who, "/api/stored/workspaces", &workspace("surface-workspace")).await?;
    anyhow::ensure!(duplicate.status == 409, "{}", duplicate.text);
    anyhow::ensure!(duplicate.json["error"] == "Workspace with id surface-workspace already exists", "{}", duplicate.text);

    let invalid = stack.post(&who, "/api/stored/workspaces", &json!({"id": "surface-bad-workspace"})).await?;
    anyhow::ensure!(invalid.status == 400, "{}", invalid.text);

    let removed = stack.delete(&who, "/api/stored/workspaces/surface-workspace").await?;
    anyhow::ensure!(removed.status == 200, "{}", removed.text);
    anyhow::ensure!(removed.json["success"] == true, "{}", removed.text);
    anyhow::ensure!(removed.json["message"] == "Workspace surface-workspace deleted successfully", "{}", removed.text);
    let gone = stack.get(&who, "/api/stored/workspaces/surface-workspace").await?;
    anyhow::ensure!(gone.status == 404, "{}", gone.text);
    Ok(())
}
