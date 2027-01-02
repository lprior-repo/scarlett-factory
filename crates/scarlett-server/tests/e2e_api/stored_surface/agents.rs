use serde_json::{Value, json};

use crate::e2e_support::{Caller, Stack};

fn agent(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "instructions": "Answer briefly.",
        "model": {"provider": "scripted", "name": "scripted"},
        "autoPublish": false
    })
}

async fn start() -> anyhow::Result<Stack> {
    let stack = Stack::start().await?;
    crate::journeys::register_provider(&stack).await?;
    Ok(stack)
}

async fn create(stack: &Stack, who: &Caller, id: &str, name: &str) -> anyhow::Result<Value> {
    let created = stack.post(who, "/api/stored/agents", &agent(id, name)).await?;
    anyhow::ensure!(created.status == 200, "create {id}: {} {}", created.status, created.text);
    Ok(created.json)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_agents_create_list_read_update_and_delete() -> anyhow::Result<()> {
    let stack = start().await?;
    let project = stack.project("surface-agents").await?;
    let who = Caller::project(project);
    let created = create(&stack, &who, "surface-agent", "Surface Agent").await?;
    anyhow::ensure!(created["id"] == "surface-agent", "{}", created);
    anyhow::ensure!(created["name"] == "Surface Agent", "{}", created);

    let listed = stack.get(&who, "/api/stored/agents?status=draft").await?;
    anyhow::ensure!(listed.status == 200, "{}", listed.text);
    anyhow::ensure!(
        listed.json["agents"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["id"] == "surface-agent")),
        "{}",
        listed.text
    );
    anyhow::ensure!(listed.json["total"].as_u64().unwrap_or(0) >= 1, "{}", listed.text);

    let read = stack.get(&who, "/api/stored/agents/surface-agent?status=draft").await?;
    anyhow::ensure!(read.status == 200, "{}", read.text);
    anyhow::ensure!(read.json["instructions"] == "Answer briefly.", "{}", read.text);

    let patched = stack
        .call(
            &who,
            "PATCH",
            "/api/stored/agents/surface-agent",
            Some(&json!({"instructions": "Answer in full sentences."})),
        )
        .await?;
    anyhow::ensure!(patched.status == 200, "{}", patched.text);
    let reread = stack.get(&who, "/api/stored/agents/surface-agent?status=draft").await?;
    anyhow::ensure!(
        reread.json["instructions"] == "Answer in full sentences.",
        "{}",
        reread.text
    );

    let missing = stack.get(&who, "/api/stored/agents/surface-missing?status=draft").await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);
    anyhow::ensure!(
        missing.json["error"] == "Stored agent with id surface-missing not found",
        "{}",
        missing.text
    );

    let duplicate = stack.post(&who, "/api/stored/agents", &agent("surface-agent", "Again")).await?;
    anyhow::ensure!(duplicate.status == 409, "{}", duplicate.text);
    anyhow::ensure!(
        duplicate.json["error"] == "Agent with id surface-agent already exists",
        "{}",
        duplicate.text
    );

    let removed = stack.delete(&who, "/api/stored/agents/surface-agent").await?;
    anyhow::ensure!(removed.status == 200, "{}", removed.text);
    anyhow::ensure!(removed.json["success"] == true, "{}", removed.text);
    anyhow::ensure!(
        removed.json["message"] == "Agent surface-agent deleted successfully",
        "{}",
        removed.text
    );
    let gone = stack.get(&who, "/api/stored/agents/surface-agent?status=draft").await?;
    anyhow::ensure!(gone.status == 404, "{}", gone.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_agents_require_a_local_project_scope() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let refused = stack
        .post(&Caller::local(), "/api/stored/agents", &agent("surface-no-scope", "No Scope"))
        .await?;
    anyhow::ensure!(refused.status == 400, "{}", refused.text);
    let cross_origin = stack
        .post(&Caller::Anonymous, "/api/stored/agents", &agent("surface-no-scope", "No Scope"))
        .await?;
    anyhow::ensure!(cross_origin.status == 401, "{}", cross_origin.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_agent_favorite_toggles_and_reports_the_count() -> anyhow::Result<()> {
    let stack = start().await?;
    let project = stack.project("surface-agent-favorite").await?;
    let who = Caller::project(project);
    create(&stack, &who, "surface-favorite-agent", "Surface Favorite").await?;

    let favorited = stack
        .put(&who, "/api/stored/agents/surface-favorite-agent/favorite", &json!({}))
        .await?;
    anyhow::ensure!(favorited.status == 200, "{}", favorited.text);
    anyhow::ensure!(favorited.json["favorited"] == true, "{}", favorited.text);
    anyhow::ensure!(favorited.json["favoriteCount"] == 1, "{}", favorited.text);

    let read = stack
        .get(&who, "/api/stored/agents/surface-favorite-agent?status=draft")
        .await?;
    anyhow::ensure!(read.json["isFavorited"] == true, "{}", read.text);

    let unfavorited = stack
        .delete(&who, "/api/stored/agents/surface-favorite-agent/favorite")
        .await?;
    anyhow::ensure!(unfavorited.status == 200, "{}", unfavorited.text);
    anyhow::ensure!(unfavorited.json["favorited"] == false, "{}", unfavorited.text);
    anyhow::ensure!(unfavorited.json["favoriteCount"] == 0, "{}", unfavorited.text);
    let after = stack
        .get(&who, "/api/stored/agents/surface-favorite-agent?status=draft")
        .await?;
    anyhow::ensure!(after.json["isFavorited"] == false, "{}", after.text);

    let missing = stack
        .delete(&who, "/api/stored/agents/surface-no-agent/favorite")
        .await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_agent_dependents_lists_referencing_agents() -> anyhow::Result<()> {
    let stack = start().await?;
    let project = stack.project("surface-dependents").await?;
    let who = Caller::project(project);
    create(&stack, &who, "surface-target", "Surface Target").await?;
    let empty = stack.get(&who, "/api/stored/agents/surface-target/dependents").await?;
    anyhow::ensure!(empty.status == 200, "{}", empty.text);
    anyhow::ensure!(empty.json["dependents"].as_array().is_some_and(|rows| rows.is_empty()), "{}", empty.text);
    anyhow::ensure!(empty.json["hiddenCount"] == 0, "{}", empty.text);

    let missing = stack.get(&who, "/api/stored/agents/surface-absent/dependents").await?;
    anyhow::ensure!(missing.status == 404, "{}", missing.text);
    anyhow::ensure!(
        missing.json["error"] == "Stored agent with id surface-absent not found",
        "{}",
        missing.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn stored_agent_versions_compare_activate_restore_and_delete() -> anyhow::Result<()> {
    let stack = start().await?;
    let project = stack.project("surface-agent-versions").await?;
    let who = Caller::project(project);
    create(&stack, &who, "surface-versioned", "Surface Versioned").await?;

    let versions = stack.get(&who, "/api/stored/agents/surface-versioned/versions").await?;
    anyhow::ensure!(versions.status == 200, "{}", versions.text);
    anyhow::ensure!(versions.json["total"] == 1, "{}", versions.text);
    let first = versions.json["versions"][0]["id"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(!first.is_empty(), "{}", versions.text);
    anyhow::ensure!(
        versions.json["versions"][0]["changeMessage"] == "Initial version",
        "{}",
        versions.text
    );

    let one = stack
        .get(&who, &format!("/api/stored/agents/surface-versioned/versions/{first}"))
        .await?;
    anyhow::ensure!(one.status == 200, "{}", one.text);
    anyhow::ensure!(one.json["id"] == first, "{}", one.text);

    let second = stack
        .post(
            &who,
            "/api/stored/agents/surface-versioned/versions",
            &json!({"changeMessage": "Second"}),
        )
        .await?;
    anyhow::ensure!(second.status == 200, "{}", second.text);
    anyhow::ensure!(second.json["changeMessage"] == "Second", "{}", second.text);
    let second_id = second.json["id"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(!second_id.is_empty() && second_id != first, "{}", second.text);

    let listed = stack.get(&who, "/api/stored/agents/surface-versioned/versions").await?;
    anyhow::ensure!(listed.json["total"] == 2, "{}", listed.text);

    let compared = stack
        .get(
            &who,
            &format!("/api/stored/agents/surface-versioned/versions/compare?from={first}&to={second_id}"),
        )
        .await?;
    anyhow::ensure!(compared.status == 200, "{}", compared.text);
    anyhow::ensure!(compared.json["diffs"].is_array(), "{}", compared.text);
    anyhow::ensure!(compared.json["fromVersion"]["id"] == first, "{}", compared.text);
    anyhow::ensure!(compared.json["toVersion"]["id"] == second_id, "{}", compared.text);

    let activated = stack
        .post(
            &who,
            &format!("/api/stored/agents/surface-versioned/versions/{first}/activate"),
            &json!({}),
        )
        .await?;
    anyhow::ensure!(activated.status == 200, "{}", activated.text);
    anyhow::ensure!(activated.json["success"] == true, "{}", activated.text);
    anyhow::ensure!(activated.json["activeVersionId"] == first, "{}", activated.text);

    let restored = stack
        .post(
            &who,
            &format!("/api/stored/agents/surface-versioned/versions/{second_id}/restore"),
            &json!({}),
        )
        .await?;
    anyhow::ensure!(restored.status == 200, "{}", restored.text);
    anyhow::ensure!(
        restored.json["changeMessage"] == "Restored from version 2",
        "{}",
        restored.text
    );

    let active_delete = stack
        .delete(&who, &format!("/api/stored/agents/surface-versioned/versions/{first}"))
        .await?;
    anyhow::ensure!(active_delete.status == 400, "{}", active_delete.text);
    anyhow::ensure!(
        active_delete.json["error"]
            == "Cannot delete the active version. Activate a different version first.",
        "{}",
        active_delete.text
    );

    let removed = stack
        .delete(&who, &format!("/api/stored/agents/surface-versioned/versions/{second_id}"))
        .await?;
    anyhow::ensure!(removed.status == 200, "{}", removed.text);
    anyhow::ensure!(removed.json["success"] == true, "{}", removed.text);

    let missing_version = stack
        .get(&who, "/api/stored/agents/surface-versioned/versions/surface-no-version")
        .await?;
    anyhow::ensure!(missing_version.status == 404, "{}", missing_version.text);
    anyhow::ensure!(
        missing_version.json["error"] == "Version with id surface-no-version not found",
        "{}",
        missing_version.text
    );

    let missing_agent = stack.get(&who, "/api/stored/agents/surface-no-agent/versions").await?;
    anyhow::ensure!(missing_agent.status == 404, "{}", missing_agent.text);
    anyhow::ensure!(
        missing_agent.json["error"] == "Agent with id surface-no-agent not found",
        "{}",
        missing_agent.text
    );
    Ok(())
}
