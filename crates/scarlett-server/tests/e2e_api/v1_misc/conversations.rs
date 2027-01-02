use serde_json::json;

use crate::e2e_support::{Caller, Stack};

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn conversations_create_fetch_items_and_delete_round_trip() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("v1-conversations").await?;
    let who = Caller::project(project);
    let created = stack.post(&who, "/api/v1/conversations", &json!({"agent_id": "code-agent", "conversation_id": "conv-1", "title": "First", "metadata": {"topic": "test"}})).await?;
    anyhow::ensure!(created.status == 200, "{} {}", created.status, created.text);
    anyhow::ensure!(created.json["id"] == "conv-1", "{}", created.text);
    anyhow::ensure!(created.json["object"] == "conversation", "{}", created.text);
    anyhow::ensure!(created.json["thread"]["id"] == "conv-1", "{}", created.text);
    anyhow::ensure!(created.json["thread"]["title"] == "First", "{}", created.text);
    anyhow::ensure!(created.json["thread"]["metadata"]["topic"] == "test", "{}", created.text);
    let fetched = stack.get(&who, "/api/v1/conversations/conv-1").await?;
    anyhow::ensure!(fetched.status == 200, "{} {}", fetched.status, fetched.text);
    anyhow::ensure!(fetched.json["id"] == "conv-1", "{}", fetched.text);
    anyhow::ensure!(fetched.json["thread"]["id"] == "conv-1", "{}", fetched.text);
    let items = stack.get(&who, "/api/v1/conversations/conv-1/items").await?;
    anyhow::ensure!(items.status == 200, "{} {}", items.status, items.text);
    anyhow::ensure!(items.json["object"] == "list", "{}", items.text);
    anyhow::ensure!(items.json["data"].as_array().is_some_and(|rows| rows.is_empty()), "{}", items.text);
    anyhow::ensure!(items.json["has_more"] == false, "{}", items.text);
    let missing = stack.get(&who, "/api/v1/conversations/missing-conv").await?;
    anyhow::ensure!(missing.status == 404, "{} {}", missing.status, missing.text);
    anyhow::ensure!(missing.json["error"] == "Conversation missing-conv was not found", "{}", missing.text);
    let deleted = stack.delete(&who, "/api/v1/conversations/conv-1").await?;
    anyhow::ensure!(deleted.status == 200, "{} {}", deleted.status, deleted.text);
    anyhow::ensure!(deleted.json["id"] == "conv-1", "{}", deleted.text);
    anyhow::ensure!(deleted.json["object"] == "conversation.deleted", "{}", deleted.text);
    anyhow::ensure!(deleted.json["deleted"] == true, "{}", deleted.text);
    let gone = stack.get(&who, "/api/v1/conversations/conv-1").await?;
    anyhow::ensure!(gone.status == 404, "{} {}", gone.status, gone.text);
    anyhow::ensure!(gone.json["error"] == "Conversation conv-1 was not found", "{}", gone.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn conversations_validation_and_agent_resolution_are_exact() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("v1-conversations-validation").await?;
    let who = Caller::project(project);
    let missing_agent = stack.post(&who, "/api/v1/conversations", &json!({})).await?;
    anyhow::ensure!(missing_agent.status == 400, "{} {}", missing_agent.status, missing_agent.text);
    anyhow::ensure!(missing_agent.json["error"] == "Invalid request body", "{}", missing_agent.text);
    anyhow::ensure!(missing_agent.json["issues"][0]["field"] == "agent_id", "{}", missing_agent.text);
    anyhow::ensure!(missing_agent.json["issues"][0]["message"] == "Invalid input: expected string, received undefined", "{}", missing_agent.text);
    let empty_agent = stack.post(&who, "/api/v1/conversations", &json!({"agent_id": ""})).await?;
    anyhow::ensure!(empty_agent.status == 400, "{} {}", empty_agent.status, empty_agent.text);
    anyhow::ensure!(empty_agent.json["error"] == "Agent ID is required", "{}", empty_agent.text);
    let unknown = stack.post(&who, "/api/v1/conversations", &json!({"agent_id": "ghost-agent"})).await?;
    anyhow::ensure!(unknown.status == 404, "{} {}", unknown.status, unknown.text);
    anyhow::ensure!(unknown.json["error"] == "Agent with id ghost-agent not found", "{}", unknown.text);
    let no_memory = stack.post(&who, "/api/v1/conversations", &json!({"agent_id": "workflow-builder"})).await?;
    anyhow::ensure!(no_memory.status == 400, "{} {}", no_memory.status, no_memory.text);
    anyhow::ensure!(no_memory.json["error"] == "Agent \"workflow-builder\" does not have memory configured", "{}", no_memory.text);
    let bad_metadata = stack.post(&who, "/api/v1/conversations", &json!({"agent_id": "code-agent", "metadata": "text"})).await?;
    anyhow::ensure!(bad_metadata.status == 400, "{} {}", bad_metadata.status, bad_metadata.text);
    anyhow::ensure!(bad_metadata.json["error"] == "Invalid request body", "{}", bad_metadata.text);
    anyhow::ensure!(bad_metadata.json["issues"][0]["field"] == "metadata", "{}", bad_metadata.text);
    anyhow::ensure!(bad_metadata.json["issues"][0]["message"] == "Invalid input: expected record, received string", "{}", bad_metadata.text);
    let anonymous = stack.post(&Caller::Anonymous, "/api/v1/conversations", &json!({"agent_id": "code-agent"})).await?;
    anyhow::ensure!(anonymous.status == 401, "{} {}", anonymous.status, anonymous.text);
    Ok(())
}
