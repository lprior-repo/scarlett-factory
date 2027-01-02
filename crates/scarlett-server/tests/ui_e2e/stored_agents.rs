use serde_json::Value;

use crate::kit::{button, until, World};

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

fn version_item(version_id: &str) -> String {
    format!("//li[@data-version-id='{version_id}']")
}

async fn get(world: &World, path: &str) -> anyhow::Result<Value> {
    let (status, body) = world.api("GET", Some(world.project), path, None).await?;
    anyhow::ensure!(status == 200, "GET {path} answered {status}: {body}");
    Ok(body)
}

async fn versions(world: &World, agent: &str) -> anyhow::Result<Vec<Value>> {
    let body = get(
        world,
        &format!("/api/stored/agents/{agent}/versions?page=0&perPage=20"),
    )
    .await?;
    Ok(body["versions"].as_array().cloned().unwrap_or_default())
}

fn published_instructions(body: &Value) -> String {
    body["instructions"].as_str().unwrap_or_default().to_owned()
}

pub async fn draft_save_versions_and_activation(world: &World) -> anyhow::Result<()> {
    let agent = world.seed("stored_agent")?;
    world.goto("/stored-agents").await?;
    world.settled().await?;
    world
        .click(&format!("//li[@data-agent-id='{agent}']//button"))
        .await?;
    world.wait_text(&format!("Stored agent: {agent}")).await?;

    let initial = versions(world, &agent).await?;
    anyhow::ensure!(
        initial.len() == 1,
        "one seeded version expected: {initial:?}"
    );
    let initial_id = initial[0]["id"].as_str().unwrap_or_default().to_owned();
    anyhow::ensure!(!initial_id.is_empty(), "seeded version id missing");
    world
        .find(&format!(
            "//li[@data-version-id='{initial_id}']//strong[contains(.,'Active')]"
        ))
        .await?;

    world.click(&button("Edit settings")).await?;
    until("the draft editor fields", || async move {
        Ok((world
            .value(&by_id("stored-agent-instructions"))
            .await
            .is_ok())
        .then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.value(&by_id("stored-agent-instructions")).await? == "Answer briefly.",
        "the editor must start from the stored draft"
    );
    anyhow::ensure!(
        world.value(&by_id("stored-agent-model")).await? == "scripted",
        "the editor must start from the stored model"
    );

    world
        .fill(
            &by_id("stored-agent-instructions"),
            "Answer with the draft wording.",
        )
        .await?;
    world
        .fill(&by_id("stored-agent-draft-preview-prompt"), "Draft prompt")
        .await?;
    world.click(&button("Preview saved draft")).await?;
    world
        .wait_text("Save your instruction and model changes before previewing the draft.")
        .await?;
    anyhow::ensure!(
        world.provider.requests().is_empty(),
        "an unsaved draft must not reach the provider"
    );

    let mark = world.mark().await?;
    world.click(&button("Save draft")).await?;
    world
        .wait_text("Draft settings saved and confirmed by readback.")
        .await?;
    anyhow::ensure!(
        world
            .sent(mark, "PATCH", &format!("/api/stored/agents/{agent}"))
            .await?
            == 1,
        "saving the draft must issue exactly one PATCH"
    );
    let published = get(
        world,
        &format!("/api/stored/agents/{agent}?status=published"),
    )
    .await?;
    anyhow::ensure!(
        published_instructions(&published) == "Answer briefly.",
        "saving a draft must not change the published version: {published}"
    );
    anyhow::ensure!(
        published["activeVersionId"].as_str() == Some(initial_id.as_str()),
        "saving a draft must not change the active version: {published}"
    );
    let draft = get(world, &format!("/api/stored/agents/{agent}?status=draft")).await?;
    anyhow::ensure!(
        published_instructions(&draft) == "Answer with the draft wording.",
        "the draft readback differs: {draft}"
    );
    let draft_version = draft["resolvedVersionId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    anyhow::ensure!(
        !draft_version.is_empty() && draft_version != initial_id,
        "saving the draft must create a new draft version: {draft}"
    );
    let wanted = draft_version.as_str();
    let agent_ref = agent.as_str();
    until("the new draft version in the list", || async move {
        Ok(versions(world, agent_ref)
            .await?
            .iter()
            .any(|v| v["id"].as_str() == Some(wanted))
            .then_some(()))
    })
    .await?;
    world
        .find(&format!(
            "{}//*[contains(.,'Edited in Scarlett')]",
            version_item(&draft_version)
        ))
        .await?;

    world.provider.script([
        crate::e2e_support::Reply::text("published answer"),
        crate::e2e_support::Reply::text("draft answer"),
    ]);
    world
        .fill(&by_id("stored-agent-preview-prompt"), "Published prompt")
        .await?;
    world.click(&button("Send preview")).await?;
    world.wait_text("Preview completed.").await?;
    world
        .fill(&by_id("stored-agent-draft-preview-prompt"), "Draft prompt")
        .await?;
    world.click(&button("Preview saved draft")).await?;
    world.wait_text("Draft preview completed.").await?;
    let requests = world.provider.requests();
    anyhow::ensure!(requests.len() == 2, "two previews expected: {requests:?}");
    let wire = |index: usize| -> String { requests[index]["messages"].to_string() };
    anyhow::ensure!(
        wire(0).contains("Answer briefly.") && !wire(0).contains("draft wording"),
        "the published preview must use the published instructions: {}",
        wire(0)
    );
    anyhow::ensure!(
        wire(1).contains("Answer with the draft wording."),
        "the draft preview must pin the saved draft version: {}",
        wire(1)
    );
    anyhow::ensure!(
        world.provider.pending() == 0,
        "both previews must be consumed"
    );

    world
        .click(&format!(
            "{}//button[contains(.,'Make active')]",
            version_item(&draft_version)
        ))
        .await?;
    world
        .wait_text(&format!(
            "Version {draft_version} is active (confirmed by readback)."
        ))
        .await?;
    let promoted = get(
        world,
        &format!("/api/stored/agents/{agent}?status=published"),
    )
    .await?;
    anyhow::ensure!(
        promoted["activeVersionId"].as_str() == Some(draft_version.as_str()),
        "activation was not stored: {promoted}"
    );
    anyhow::ensure!(
        published_instructions(&promoted) == "Answer with the draft wording.",
        "the activated version must become published: {promoted}"
    );
    world
        .find(&format!(
            "{}//strong[contains(.,'Active')]",
            version_item(&draft_version)
        ))
        .await?;
    world
        .find(&format!(
            "{}//button[contains(.,'Make active')]",
            version_item(&initial_id)
        ))
        .await?;

    world.reload().await?;
    world.settled().await?;
    world
        .click(&format!("//li[@data-agent-id='{agent}']//button"))
        .await?;
    world.click(&button("Edit settings")).await?;
    until("the reloaded draft editor", || async move {
        Ok((world
            .value(&by_id("stored-agent-instructions"))
            .await
            .is_ok())
        .then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.value(&by_id("stored-agent-instructions")).await? == "Answer with the draft wording.",
        "the saved draft must survive a reload"
    );
    Ok(())
}

pub async fn draft_editor_retries_a_failed_load(world: &World) -> anyhow::Result<()> {
    let agent = world.seed("stored_agent")?;
    world.goto("/stored-agents").await?;
    world.settled().await?;
    world
        .click(&format!("//li[@data-agent-id='{agent}']//button"))
        .await?;
    world.fail("status=draft", 500).await?;
    world.click(&button("Edit settings")).await?;
    world.wait_text("Could not edit this stored agent:").await?;
    anyhow::ensure!(
        world.count(&by_id("stored-agent-instructions")).await? == 0,
        "a failed draft load must not show the editor fields"
    );
    world.heal().await?;
    let mark = world.mark().await?;
    world.click(&button("Retry loading settings")).await?;
    until("the retried draft editor", || async move {
        Ok((world
            .value(&by_id("stored-agent-instructions"))
            .await
            .is_ok())
        .then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "GET", "status=draft").await? >= 1,
        "Retry loading settings must issue a new draft request"
    );
    world
        .wait_no_text("Could not edit this stored agent:")
        .await?;
    anyhow::ensure!(
        world.value(&by_id("stored-agent-instructions")).await? == "Answer briefly.",
        "the retried load must show the stored draft"
    );
    Ok(())
}
