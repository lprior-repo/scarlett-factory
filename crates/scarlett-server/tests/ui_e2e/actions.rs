use serde_json::Value;

use crate::kit::{button, labelled, testid, until, World};

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

async fn api_status(world: &World, path: &str) -> anyhow::Result<u16> {
    Ok(world.api("GET", Some(world.project), path, None).await?.0)
}

async fn api_json(world: &World, path: &str) -> anyhow::Result<Value> {
    let (status, body) = world.api("GET", Some(world.project), path, None).await?;
    anyhow::ensure!(status == 200, "GET {path} answered {status}: {body}");
    Ok(body)
}

pub async fn stored_agents(world: &World) -> anyhow::Result<()> {
    world.goto("/stored-agents").await?;
    world.settled().await?;
    let create = |id: &'static str| async move {
        world.fill(&by_id("stored-agent-create-id"), id).await?;
        world
            .fill(&by_id("stored-agent-create-name"), "Created by the browser")
            .await?;
        world
            .fill(
                &by_id("stored-agent-create-instructions"),
                "Answer in one line.",
            )
            .await?;
        world
            .fill(&by_id("stored-agent-create-model"), "scripted")
            .await
    };

    create("ui-agent-one").await?;
    let mark = world.mark().await?;
    world
        .double_click(&testid("stored-agent-create-submit"))
        .await?;
    until("the created agent on the page", || async move {
        Ok(world
            .body_text()
            .await?
            .contains("ui-agent-one")
            .then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/stored/agents").await? == 1,
        "a double click on Create stored agent must send one request"
    );
    let stored = api_json(world, "/api/stored/agents/ui-agent-one").await?;
    anyhow::ensure!(
        stored["name"] == "Created by the browser",
        "stored name differs: {stored}"
    );

    create("ui-agent-two").await?;
    world.block("*/api/stored/agents").await?;
    world.click(&testid("stored-agent-create-submit")).await?;
    world.find("//*[@role='alert']").await?;
    anyhow::ensure!(
        api_status(world, "/api/stored/agents/ui-agent-two").await? == 404,
        "a failed create must not store the agent"
    );
    world.unblock().await?;
    world.click(&testid("stored-agent-create-submit")).await?;
    until("the retried agent in the API", || async move {
        Ok((api_status(world, "/api/stored/agents/ui-agent-two").await? == 200).then_some(()))
    })
    .await?;

    let row = "//*[self::button or self::a][contains(normalize-space(.),'ui-agent-two')]";
    world.click(row).await?;
    world.click(&testid("stored-agent-delete")).await?;
    world.find(&testid("stored-agent-delete-confirm")).await?;
    world.click(&testid("stored-agent-delete-cancel")).await?;
    world.gone(&testid("stored-agent-delete-confirm")).await?;
    anyhow::ensure!(
        api_status(world, "/api/stored/agents/ui-agent-two").await? == 200,
        "cancelling the confirmation must keep the agent"
    );
    world.click(&testid("stored-agent-delete")).await?;
    let mark = world.mark().await?;
    world
        .double_click(&testid("stored-agent-delete-submit"))
        .await?;
    until("the agent to be deleted", || async move {
        Ok((api_status(world, "/api/stored/agents/ui-agent-two").await? == 404).then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world
            .sent(mark, "DELETE", "/api/stored/agents/ui-agent-two")
            .await?
            == 1,
        "a double click on Confirm delete must send one request"
    );
    Ok(())
}

pub async fn prompt_blocks(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/cms/prompts/create"))
        .await?;
    world.settled().await?;
    world.fill(&by_id("prompt-name"), "Browser prompt").await?;
    world
        .fill(&by_id("prompt-description"), "made by a user")
        .await?;
    world
        .fill(&by_id("prompt-content"), "Say hello to the reader")
        .await?;
    world.block("*/api/stored/prompt-blocks").await?;
    world.click(&testid("prompt-create")).await?;
    world.wait_text("Failed to create prompt block").await?;
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&testid("prompt-create")).await?;
    world.wait_path("/edit").await?;
    anyhow::ensure!(
        world
            .sent(mark, "POST", "/api/stored/prompt-blocks")
            .await?
            == 1,
        "a double click on Create prompt block must send one request"
    );
    let path = world.path().await?;
    let id = path
        .split("/prompts/")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("no prompt id in {path}"))?;
    let id = id.as_str();
    let block = api_json(
        world,
        &format!("/api/stored/prompt-blocks/{id}?status=draft"),
    )
    .await?;
    anyhow::ensure!(
        block.to_string().contains("Browser prompt"),
        "stored block differs: {block}"
    );

    world.settled().await?;
    world
        .fill(&by_id("prompt-description"), "edited by a user")
        .await?;
    world.click(&testid("prompt-save")).await?;
    until("the edited description in the API", || async move {
        let block = api_json(
            world,
            &format!("/api/stored/prompt-blocks/{id}?status=draft"),
        )
        .await?;
        Ok(block.to_string().contains("edited by a user").then_some(()))
    })
    .await?;

    world.click(&testid("prompt-block-delete")).await?;
    world.click(&testid("prompt-block-delete-cancel")).await?;
    anyhow::ensure!(
        api_status(world, &format!("/api/stored/prompt-blocks/{id}")).await? == 200,
        "cancelling the confirmation must keep the block"
    );
    world.click(&testid("prompt-block-delete")).await?;
    let mark = world.mark().await?;
    world
        .double_click(&testid("prompt-block-delete-confirm"))
        .await?;
    until("the block to be deleted", || async move {
        Ok(
            (api_status(world, &format!("/api/stored/prompt-blocks/{id}")).await? == 404)
                .then_some(()),
        )
    })
    .await?;
    anyhow::ensure!(
        world
            .sent(mark, "DELETE", &format!("/api/stored/prompt-blocks/{id}"))
            .await?
            == 1,
        "a double click on the delete confirmation must send one request"
    );
    Ok(())
}

pub async fn variables(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let list = format!("/factories/{project}/settings/variables");
    world.goto(&format!("{list}/new")).await?;
    world.settled().await?;
    world
        .fill(&labelled("Variable name"), "UI_VARIABLE")
        .await?;
    world.fill(&labelled("Variable value"), "first").await?;
    world.block("*/api/v1/variables").await?;
    world.click(&button("Save variable")).await?;
    world.find("//*[@role='alert']").await?;
    world.unblock().await?;
    let mark = world.mark().await?;
    world.double_click(&button("Save variable")).await?;
    world.wait_path("/settings/variables").await?;
    until("the variable in the list", || async move {
        Ok(world
            .body_text()
            .await?
            .contains("UI_VARIABLE")
            .then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/v1/variables").await? == 1,
        "a double click on Save variable must send one request"
    );
    let stored = api_json(world, "/api/v1/variables").await?;
    anyhow::ensure!(
        stored.to_string().contains("first"),
        "stored variables differ: {stored}"
    );

    world.goto(&format!("{list}/UI_VARIABLE/edit")).await?;
    world.settled().await?;
    world.fill(&labelled("Variable value"), "second").await?;
    world.click(&button("Save changes")).await?;
    until("the edited value in the API", || async move {
        let stored = api_json(world, "/api/v1/variables").await?;
        Ok(stored.to_string().contains("second").then_some(()))
    })
    .await?;

    world.goto(&list).await?;
    world.settled().await?;
    world.click(&button("Actions for UI_VARIABLE")).await?;
    world
        .click("//*[@role='menuitem' or self::button][normalize-space(.)='Delete']")
        .await?;
    world.find("//*[@aria-label='Delete variable']").await?;
    let confirm = "//*[@aria-label='Delete variable']//button[normalize-space(.)='Delete']";
    let mark = world.mark().await?;
    world.double_click(confirm).await?;
    until("the variable to disappear from the list", || async move {
        Ok((!world.body_text().await?.contains("UI_VARIABLE")).then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "DELETE", "/api/v1/variables").await? == 1,
        "a double click on the delete confirmation must send one request"
    );
    Ok(())
}
