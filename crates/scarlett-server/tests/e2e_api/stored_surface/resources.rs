use serde_json::{Value, json};

use crate::e2e_support::{Caller, Stack};

async fn member(stack: &Stack, name: &str) -> anyhow::Result<Caller> {
    let project = stack.project(name).await?;
    let token = stack.token(&[project]).await?;
    Ok(Caller::token(&token, project))
}

fn mcp(id: &str) -> Value {
    json!({
        "id": id,
        "name": "Surface MCP",
        "description": "first",
        "servers": {"docs": {"type": "http", "url": "https://example.invalid/mcp"}}
    })
}

fn prompt(id: &str) -> Value {
    json!({"id": id, "name": "Surface Prompt", "description": "first", "content": "Hello {{name}}"})
}

fn scorer(id: &str) -> Value {
    json!({"id": id, "name": "Surface Scorer", "description": "first", "type": "llm-judge"})
}

async fn create(stack: &Stack, who: &Caller, path: &str, body: &Value) -> anyhow::Result<Value> {
    let created = stack.post(who, path, body).await?;
    anyhow::ensure!(created.status == 200, "create {path}: {} {}", created.status, created.text);
    Ok(created.json)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_mcp_clients_cover_crud_and_versions() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = member(&stack, "surface-mcp").await?;
    let created = create(&stack, &who, "/api/stored/mcp-clients", &mcp("surface-mcp")).await?;
    anyhow::ensure!(created["id"] == "surface-mcp", "{}", created);
    anyhow::ensure!(created["status"] == "draft", "{}", created);
    anyhow::ensure!(created["servers"]["docs"]["url"] == "https://example.invalid/mcp", "{}", created);

    let listed = stack.get(&who, "/api/stored/mcp-clients?status=draft").await?;
    anyhow::ensure!(listed.status == 200, "{}", listed.text);
    anyhow::ensure!(listed.json["mcpClients"].as_array().is_some_and(|rows| rows.iter().any(|row| row["id"] == "surface-mcp")), "{}", listed.text);
    anyhow::ensure!(listed.json["total"].as_u64().unwrap_or(0) >= 1, "{}", listed.text);

    let read = stack.get(&who, "/api/stored/mcp-clients/surface-mcp?status=draft").await?;
    anyhow::ensure!(read.status == 200, "{}", read.text);
    anyhow::ensure!(read.json["description"] == "first", "{}", read.text);

    let patched = stack.call(&who, "PATCH", "/api/stored/mcp-clients/surface-mcp", Some(&json!({"description": "second"}))).await?;
    anyhow::ensure!(patched.status == 200, "{}", patched.text);
    let reread = stack.get(&who, "/api/stored/mcp-clients/surface-mcp?status=draft").await?;
    anyhow::ensure!(reread.json["description"] == "second", "{}", reread.text);

    let versions = stack.get(&who, "/api/stored/mcp-clients/surface-mcp/versions?orderBy%5Bfield%5D=versionNumber&orderBy%5Bdirection%5D=ASC").await?;
    anyhow::ensure!(versions.status == 200, "{}", versions.text);
    anyhow::ensure!(versions.json["total"] == 2, "{}", versions.text);
    anyhow::ensure!(versions.json["versions"][1]["changeMessage"] == "Auto-saved after edit", "{}", versions.text);
    let first = versions.json["versions"][0]["id"].as_str().unwrap_or_default().to_owned();
    let second = versions.json["versions"][1]["id"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(!first.is_empty() && !second.is_empty() && first != second, "{}", versions.text);

    let one = stack.get(&who, "/api/stored/mcp-clients/surface-mcp/versions/surface-no-version").await?;
    anyhow::ensure!(one.status == 404, "{}", one.text);
    anyhow::ensure!(one.json["error"] == "Version with id surface-no-version not found", "{}", one.text);

    let missing_compare = stack.get(&who, "/api/stored/mcp-clients/surface-mcp/versions/compare?from=surface-no-version&to=surface-no-version").await?;
    anyhow::ensure!(missing_compare.status == 404, "{}", missing_compare.text);
    let missing_activate = stack.post(&who, "/api/stored/mcp-clients/surface-mcp/versions/surface-no-version/activate", &json!({})).await?;
    anyhow::ensure!(missing_activate.status == 404, "{}", missing_activate.text);
    let missing_restore = stack.post(&who, "/api/stored/mcp-clients/surface-mcp/versions/surface-no-version/restore", &json!({})).await?;
    anyhow::ensure!(missing_restore.status == 404, "{}", missing_restore.text);
    let missing_delete = stack.delete(&who, "/api/stored/mcp-clients/surface-mcp/versions/surface-no-version").await?;
    anyhow::ensure!(missing_delete.status == 404, "{}", missing_delete.text);

    let compared = stack.get(&who, &format!("/api/stored/mcp-clients/surface-mcp/versions/compare?from={first}&to={second}")).await?;
    anyhow::ensure!(compared.status == 200, "{}", compared.text);
    anyhow::ensure!(compared.json["diffs"].as_array().is_some_and(|diffs| diffs.iter().any(|diff| diff["field"] == "description" && diff["previousValue"] == "first" && diff["currentValue"] == "second")), "{}", compared.text);
    anyhow::ensure!(compared.json["fromVersion"]["id"] == first, "{}", compared.text);
    anyhow::ensure!(compared.json["toVersion"]["id"] == second, "{}", compared.text);

    let created_version = stack.post(&who, "/api/stored/mcp-clients/surface-mcp/versions", &json!({"changeMessage": "Third"})).await?;
    anyhow::ensure!(created_version.status == 200, "{}", created_version.text);
    anyhow::ensure!(created_version.json["changeMessage"] == "Third", "{}", created_version.text);
    anyhow::ensure!(created_version.json["description"] == "second", "{}", created_version.text);

    let activated = stack.post(&who, &format!("/api/stored/mcp-clients/surface-mcp/versions/{first}/activate"), &json!({})).await?;
    anyhow::ensure!(activated.status == 200, "{}", activated.text);
    anyhow::ensure!(activated.json["activeVersionId"] == first, "{}", activated.text);
    anyhow::ensure!(activated.json["message"] == "Version 1 is now active", "{}", activated.text);

    let restored = stack.post(&who, &format!("/api/stored/mcp-clients/surface-mcp/versions/{second}/restore"), &json!({})).await?;
    anyhow::ensure!(restored.status == 200, "{}", restored.text);
    anyhow::ensure!(restored.json["changeMessage"] == "Restored from version 2", "{}", restored.text);
    anyhow::ensure!(restored.json["description"] == "second", "{}", restored.text);

    let active_delete = stack.delete(&who, &format!("/api/stored/mcp-clients/surface-mcp/versions/{first}")).await?;
    anyhow::ensure!(active_delete.status == 400, "{}", active_delete.text);
    anyhow::ensure!(active_delete.json["error"] == "Cannot delete the active version. Activate a different version first.", "{}", active_delete.text);

    let removed_version = stack.delete(&who, &format!("/api/stored/mcp-clients/surface-mcp/versions/{second}")).await?;
    anyhow::ensure!(removed_version.status == 200, "{}", removed_version.text);
    anyhow::ensure!(removed_version.json["success"] == true, "{}", removed_version.text);
    anyhow::ensure!(removed_version.json["message"] == "Version 2 deleted successfully", "{}", removed_version.text);

    let missing_parent = stack.get(&who, "/api/stored/mcp-clients/surface-no-mcp/versions").await?;
    anyhow::ensure!(missing_parent.status == 404, "{}", missing_parent.text);
    anyhow::ensure!(missing_parent.json["error"] == "MCP client with id surface-no-mcp not found", "{}", missing_parent.text);

    let missing = stack.get(&who, "/api/stored/mcp-clients/surface-no-mcp?status=draft").await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);
    anyhow::ensure!(missing.json["error"] == "Stored MCP client with id surface-no-mcp not found", "{}", missing.text);

    let invalid = stack.post(&who, "/api/stored/mcp-clients", &json!({"id": "surface-bad-mcp", "name": "Bad", "servers": {"s": {"type": "carrier-pigeon"}}})).await?;
    anyhow::ensure!(invalid.status == 400, "{}", invalid.text);

    let duplicate = stack.post(&who, "/api/stored/mcp-clients", &mcp("surface-mcp")).await?;
    anyhow::ensure!(duplicate.status == 409, "{}", duplicate.text);
    anyhow::ensure!(duplicate.json["error"] == "MCP client with id surface-mcp already exists", "{}", duplicate.text);

    let removed = stack.delete(&who, "/api/stored/mcp-clients/surface-mcp").await?;
    anyhow::ensure!(removed.status == 200, "{}", removed.text);
    anyhow::ensure!(removed.json["success"] == true, "{}", removed.text);
    anyhow::ensure!(removed.json["message"] == "MCP client surface-mcp deleted successfully", "{}", removed.text);
    let gone = stack.get(&who, "/api/stored/mcp-clients/surface-mcp?status=draft").await?;
    anyhow::ensure!(gone.status == 404, "{}", gone.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_prompt_blocks_cover_crud_and_versions() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = member(&stack, "surface-prompt").await?;
    let created = create(&stack, &who, "/api/stored/prompt-blocks", &prompt("surface-prompt")).await?;
    anyhow::ensure!(created["id"] == "surface-prompt", "{}", created);
    anyhow::ensure!(created["content"] == "Hello {{name}}", "{}", created);

    let listed = stack.get(&who, "/api/stored/prompt-blocks").await?;
    anyhow::ensure!(listed.status == 200, "{}", listed.text);
    anyhow::ensure!(listed.json["promptBlocks"].is_array(), "{}", listed.text);
    anyhow::ensure!(listed.json["total"].as_u64().unwrap_or(0) >= 1, "{}", listed.text);

    let read = stack.get(&who, "/api/stored/prompt-blocks/surface-prompt?status=draft").await?;
    anyhow::ensure!(read.status == 200, "{}", read.text);
    anyhow::ensure!(read.json["description"] == "first", "{}", read.text);

    let patched = stack.call(&who, "PATCH", "/api/stored/prompt-blocks/surface-prompt", Some(&json!({"content": "Goodbye {{name}}"}))).await?;
    anyhow::ensure!(patched.status == 200, "{}", patched.text);
    let reread = stack.get(&who, "/api/stored/prompt-blocks/surface-prompt?status=draft").await?;
    anyhow::ensure!(reread.json["content"] == "Goodbye {{name}}", "{}", reread.text);

    let versions = stack.get(&who, "/api/stored/prompt-blocks/surface-prompt/versions?orderBy%5Bfield%5D=versionNumber&orderBy%5Bdirection%5D=ASC").await?;
    anyhow::ensure!(versions.status == 200, "{}", versions.text);
    anyhow::ensure!(versions.json["total"] == 2, "{}", versions.text);
    let first = versions.json["versions"][0]["id"].as_str().unwrap_or_default().to_owned();
    let second = versions.json["versions"][1]["id"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(!first.is_empty() && first != second, "{}", versions.text);

    let one = stack.get(&who, &format!("/api/stored/prompt-blocks/surface-prompt/versions/{first}")).await?;
    anyhow::ensure!(one.status == 200, "{}", one.text);
    anyhow::ensure!(one.json["id"] == first, "{}", one.text);
    anyhow::ensure!(one.json["content"] == "Hello {{name}}", "{}", one.text);

    let missing_compare = stack.get(&who, "/api/stored/prompt-blocks/surface-prompt/versions/compare?from=surface-no-version&to=surface-no-version").await?;
    anyhow::ensure!(missing_compare.status == 404, "{}", missing_compare.text);
    let missing_activate = stack.post(&who, "/api/stored/prompt-blocks/surface-prompt/versions/surface-no-version/activate", &json!({})).await?;
    anyhow::ensure!(missing_activate.status == 404, "{}", missing_activate.text);
    let missing_restore = stack.post(&who, "/api/stored/prompt-blocks/surface-prompt/versions/surface-no-version/restore", &json!({})).await?;
    anyhow::ensure!(missing_restore.status == 404, "{}", missing_restore.text);
    let missing_delete = stack.delete(&who, "/api/stored/prompt-blocks/surface-prompt/versions/surface-no-version").await?;
    anyhow::ensure!(missing_delete.status == 404, "{}", missing_delete.text);
    let missing_one = stack.get(&who, "/api/stored/prompt-blocks/surface-prompt/versions/surface-no-version").await?;
    anyhow::ensure!(missing_one.status == 404, "{}", missing_one.text);

    let compared = stack.get(&who, &format!("/api/stored/prompt-blocks/surface-prompt/versions/compare?from={first}&to={second}")).await?;
    anyhow::ensure!(compared.status == 200, "{}", compared.text);
    anyhow::ensure!(compared.json["diffs"].as_array().is_some_and(|diffs| diffs.iter().any(|diff| diff["field"] == "content" && diff["currentValue"] == "Goodbye {{name}}")), "{}", compared.text);

    let restored = stack.post(&who, &format!("/api/stored/prompt-blocks/surface-prompt/versions/{first}/restore"), &json!({})).await?;
    anyhow::ensure!(restored.status == 200, "{}", restored.text);
    anyhow::ensure!(restored.json["content"] == "Hello {{name}}", "{}", restored.text);
    anyhow::ensure!(restored.json["changeMessage"] == "Restored from version 1", "{}", restored.text);

    let removed_version = stack.delete(&who, &format!("/api/stored/prompt-blocks/surface-prompt/versions/{second}")).await?;
    anyhow::ensure!(removed_version.status == 200, "{}", removed_version.text);
    anyhow::ensure!(removed_version.json["success"] == true, "{}", removed_version.text);

    let missing_parent = stack.get(&who, "/api/stored/prompt-blocks/surface-no-prompt/versions").await?;
    anyhow::ensure!(missing_parent.status == 404, "{}", missing_parent.text);
    anyhow::ensure!(missing_parent.json["error"] == "Prompt block with id surface-no-prompt not found", "{}", missing_parent.text);

    let missing = stack.get(&who, "/api/stored/prompt-blocks/surface-no-prompt?status=draft").await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);
    anyhow::ensure!(missing.json["error"] == "Stored prompt block with id surface-no-prompt not found", "{}", missing.text);

    let invalid = stack.post(&who, "/api/stored/prompt-blocks", &json!({"id": "surface-bad-prompt", "name": "Bad", "content": 4})).await?;
    anyhow::ensure!(invalid.status == 400, "{}", invalid.text);

    let duplicate = stack.post(&who, "/api/stored/prompt-blocks", &prompt("surface-prompt")).await?;
    anyhow::ensure!(duplicate.status == 409, "{}", duplicate.text);
    anyhow::ensure!(duplicate.json["error"] == "Prompt block with id surface-prompt already exists", "{}", duplicate.text);

    let removed = stack.delete(&who, "/api/stored/prompt-blocks/surface-prompt").await?;
    anyhow::ensure!(removed.status == 200, "{}", removed.text);
    anyhow::ensure!(removed.json["message"] == "Prompt block surface-prompt deleted successfully", "{}", removed.text);
    let gone = stack.get(&who, "/api/stored/prompt-blocks/surface-prompt?status=draft").await?;
    anyhow::ensure!(gone.status == 404, "{}", gone.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_scorers_cover_crud_and_versions() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let who = member(&stack, "surface-scorer").await?;
    let created = create(&stack, &who, "/api/stored/scorers", &scorer("surface-scorer")).await?;
    anyhow::ensure!(created["id"] == "surface-scorer", "{}", created);
    anyhow::ensure!(created["type"] == "llm-judge", "{}", created);

    let listed = stack.get(&who, "/api/stored/scorers?status=draft").await?;
    anyhow::ensure!(listed.status == 200, "{}", listed.text);
    anyhow::ensure!(listed.json["scorerDefinitions"].as_array().is_some_and(|rows| rows.iter().any(|row| row["id"] == "surface-scorer")), "{}", listed.text);

    let read = stack.get(&who, "/api/stored/scorers/surface-scorer?status=draft").await?;
    anyhow::ensure!(read.status == 200, "{}", read.text);
    anyhow::ensure!(read.json["description"] == "first", "{}", read.text);

    let patched = stack.call(&who, "PATCH", "/api/stored/scorers/surface-scorer", Some(&json!({"description": "second"}))).await?;
    anyhow::ensure!(patched.status == 200, "{}", patched.text);
    let reread = stack.get(&who, "/api/stored/scorers/surface-scorer?status=draft").await?;
    anyhow::ensure!(reread.json["description"] == "second", "{}", reread.text);

    let versions = stack.get(&who, "/api/stored/scorers/surface-scorer/versions?orderBy%5Bfield%5D=versionNumber&orderBy%5Bdirection%5D=ASC").await?;
    anyhow::ensure!(versions.status == 200, "{}", versions.text);
    anyhow::ensure!(versions.json["total"] == 2, "{}", versions.text);
    let first = versions.json["versions"][0]["id"].as_str().unwrap_or_default().to_owned();
    let second = versions.json["versions"][1]["id"].as_str().unwrap_or_default().to_owned();

    let one = stack.get(&who, &format!("/api/stored/scorers/surface-scorer/versions/{second}")).await?;
    anyhow::ensure!(one.status == 200, "{}", one.text);
    anyhow::ensure!(one.json["description"] == "second", "{}", one.text);

    let missing_compare = stack.get(&who, "/api/stored/scorers/surface-scorer/versions/compare?from=surface-no-version&to=surface-no-version").await?;
    anyhow::ensure!(missing_compare.status == 404, "{}", missing_compare.text);
    let missing_activate = stack.post(&who, "/api/stored/scorers/surface-scorer/versions/surface-no-version/activate", &json!({})).await?;
    anyhow::ensure!(missing_activate.status == 404, "{}", missing_activate.text);
    let missing_restore = stack.post(&who, "/api/stored/scorers/surface-scorer/versions/surface-no-version/restore", &json!({})).await?;
    anyhow::ensure!(missing_restore.status == 404, "{}", missing_restore.text);
    let missing_delete = stack.delete(&who, "/api/stored/scorers/surface-scorer/versions/surface-no-version").await?;
    anyhow::ensure!(missing_delete.status == 404, "{}", missing_delete.text);
    let missing_one = stack.get(&who, "/api/stored/scorers/surface-scorer/versions/surface-no-version").await?;
    anyhow::ensure!(missing_one.status == 404, "{}", missing_one.text);

    let compared = stack.get(&who, &format!("/api/stored/scorers/surface-scorer/versions/compare?from={first}&to={second}")).await?;
    anyhow::ensure!(compared.status == 200, "{}", compared.text);
    anyhow::ensure!(compared.json["diffs"].as_array().is_some_and(|diffs| diffs.iter().any(|diff| diff["field"] == "description")), "{}", compared.text);

    let activated = stack.post(&who, &format!("/api/stored/scorers/surface-scorer/versions/{second}/activate"), &json!({})).await?;
    anyhow::ensure!(activated.status == 200, "{}", activated.text);
    anyhow::ensure!(activated.json["activeVersionId"] == second, "{}", activated.text);
    anyhow::ensure!(activated.json["message"] == "Version 2 is now active", "{}", activated.text);

    let restored = stack.post(&who, &format!("/api/stored/scorers/surface-scorer/versions/{first}/restore"), &json!({})).await?;
    anyhow::ensure!(restored.status == 200, "{}", restored.text);
    anyhow::ensure!(restored.json["description"] == "first", "{}", restored.text);

    let active_delete = stack.delete(&who, &format!("/api/stored/scorers/surface-scorer/versions/{second}")).await?;
    anyhow::ensure!(active_delete.status == 400, "{}", active_delete.text);

    let missing_parent = stack.get(&who, "/api/stored/scorers/surface-no-scorer/versions").await?;
    anyhow::ensure!(missing_parent.status == 404, "{}", missing_parent.text);
    anyhow::ensure!(missing_parent.json["error"] == "Scorer with id surface-no-scorer not found", "{}", missing_parent.text);

    let missing = stack.get(&who, "/api/stored/scorers/surface-no-scorer?status=draft").await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);
    anyhow::ensure!(missing.json["error"] == "Stored scorer definition with id surface-no-scorer not found", "{}", missing.text);

    let invalid = stack.post(&who, "/api/stored/scorers", &json!({"id": "surface-bad-scorer", "name": "Bad"})).await?;
    anyhow::ensure!(invalid.status == 400, "{}", invalid.text);

    let duplicate = stack.post(&who, "/api/stored/scorers", &scorer("surface-scorer")).await?;
    anyhow::ensure!(duplicate.status == 409, "{}", duplicate.text);
    anyhow::ensure!(duplicate.json["error"] == "Scorer definition with id surface-scorer already exists", "{}", duplicate.text);

    let removed = stack.delete(&who, "/api/stored/scorers/surface-scorer").await?;
    anyhow::ensure!(removed.status == 200, "{}", removed.text);
    anyhow::ensure!(removed.json["message"] == "Scorer definition surface-scorer deleted successfully", "{}", removed.text);
    let gone = stack.get(&who, "/api/stored/scorers/surface-scorer?status=draft").await?;
    anyhow::ensure!(gone.status == 404, "{}", gone.text);
    Ok(())
}
