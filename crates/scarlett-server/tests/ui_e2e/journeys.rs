use serde_json::json;

use crate::e2e_support::Reply;
use crate::kit::{button, testid, until, World};

pub async fn switch_projects(world: &World) -> anyhow::Result<()> {
    let (alpha, beta) = (world.project, world.other);
    world.goto("/").await?;
    world.settled().await?;
    let pick = format!("//main[@data-testid='factory-picker']//a[contains(@href,'{alpha}')]");
    world.click(&pick).await?;
    world.wait_path(&format!("/factories/{alpha}")).await?;
    world.settled().await?;
    world.wait_text("E2E Alpha").await?;

    world.click(&testid("factory-switcher-toggle")).await?;
    world.click(&format!("//*[@data-testid='factory-option'][contains(normalize-space(.),'E2E Beta')] | //*[@data-testid='factory-option']//a[contains(@href,'{beta}')]")).await?;
    world.wait_path(&format!("/factories/{beta}")).await?;
    world.settled().await?;
    world.wait_text("E2E Beta").await?;
    let text = world.body_text().await?;
    anyhow::ensure!(
        !text.contains("E2E card") && !text.contains("E2E Agent"),
        "project Beta shows data of project Alpha"
    );
    let leaked: Vec<String> = world
        .since(0)
        .await?
        .iter()
        .filter(|r| r.is_api() && r.url.contains(&alpha.to_string()))
        .map(|r| r.describe())
        .collect();
    anyhow::ensure!(
        leaked.is_empty(),
        "after switching, requests still name project Alpha: {leaked:?}"
    );
    Ok(())
}

pub async fn chat_streams_answer(world: &World) -> anyhow::Result<()> {
    let agent = world.seed("stored_agent")?;
    world
        .provider
        .script([Reply::text("The scripted answer is forty-two.")]);
    world.goto("/stored-agents").await?;
    world.settled().await?;
    world
        .click(&format!(
            "//*[self::button or self::a][contains(normalize-space(.),'{agent}')]"
        ))
        .await?;
    world
        .fill(
            "//*[@id='stored-agent-preview-prompt']",
            "What is the answer?",
        )
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Send preview")).await?;
    until("the streamed answer", || async move {
        let text = world
            .text_of("//*[@id='stored-agent-preview-output']")
            .await
            .unwrap_or_default();
        Ok(text.contains("forty-two").then_some(()))
    })
    .await?;
    world.wait_text("Preview completed.").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/").await? >= 1,
        "the preview must be a real request to the server"
    );
    anyhow::ensure!(
        world.provider.pending() == 0,
        "the scripted provider was not asked for the reply"
    );
    Ok(())
}

pub async fn approve_tool(world: &World) -> anyhow::Result<()> {
    let thread = world.seed("thread_id")?;
    let project = world.project;
    world.provider.script([
        Reply::tool("factory_read_file", json!({"path": "README.md"})),
        Reply::text("I read the file."),
    ]);
    world
        .goto(&format!("/factories/{project}/user/threads/{thread}"))
        .await?;
    world.settled().await?;
    world
        .fill("//*[@id='session-message']", "Please read the readme")
        .await?;
    world.click(&button("Send message")).await?;
    let approval = "//section[@data-tool-approval='pending']";
    world.find(approval).await?;
    let name = world.attribute(approval, "data-tool-name").await?;
    anyhow::ensure!(
        name.as_deref() == Some("factory_read_file"),
        "unexpected tool {name:?}"
    );
    let mark = world.mark().await?;
    world.click(&button("Approve once")).await?;
    world.gone(approval).await?;
    world.wait_text("I read the file.").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/").await? >= 1,
        "approving sent no request"
    );
    Ok(())
}

pub async fn workflow_run(world: &World) -> anyhow::Result<()> {
    let workflow = world.seed("workflow_id")?;
    world.goto(&format!("/workflows/{workflow}")).await?;
    world.settled().await?;
    world.fill("//*[@id='workflow-input']", "{}").await?;
    let mark = world.mark().await?;
    world.double_click(&button("Start run")).await?;
    world.wait_path("/runs/").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/start").await? + world.sent(mark, "POST", "/create").await? <= 2,
        "a double click on Start run must not start two runs"
    );
    world.wait_text("Workflow run").await?;
    let run_path = world.path().await?;
    world.reload().await?;
    world.settled().await?;
    anyhow::ensure!(
        world.path().await? == run_path,
        "reload changed the address"
    );
    world.wait_text("Workflow run").await?;
    let mark = world.mark().await?;
    world.click(&button("Cancel run")).await?;
    world.wait_text("Workflow run cancelled").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/cancel").await? == 1,
        "one cancellation must send exactly one request"
    );
    until("the refreshed run detail", || async {
        Ok((world.sent(mark, "GET", "/runs/").await? >= 2).then_some(()))
    })
    .await?;
    Ok(())
}
