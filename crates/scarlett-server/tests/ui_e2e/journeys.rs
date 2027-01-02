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

pub async fn reject_tool(world: &World) -> anyhow::Result<()> {
    let thread = world.seed("thread_id")?;
    let path = format!("/factories/{}/user/threads/{thread}", world.project);
    let prompt = "Read the project readme only if I approve.";
    let finished = "I continued without reading the file.";
    let before = world.provider.requests().len();
    world.provider.script([
        Reply::tool("factory_read_file", json!({"path":"README.md"})),
        Reply::text(finished),
    ]);
    world.goto(&path).await?;
    world.settled().await?;
    world.fill("//*[@id='session-message']", prompt).await?;
    world.click(&button("Send message")).await?;
    let approval = "//section[@data-tool-approval='pending'][@data-tool-name='factory_read_file']";
    world.find(approval).await?;
    let call = world.attribute(approval, "data-tool-call-id").await?
        .ok_or_else(|| anyhow::anyhow!("approval omitted call ID"))?;
    let mark = world.mark().await?;
    world.click(&button("Deny")).await?;
    world.gone(approval).await?;
    world.wait_text("Request denied.").await?;
    world.wait_text(finished).await?;
    assert_eq!(world.sent(mark, "POST", "/tool-approval").await?, 1);
    let requests = world.provider.requests();
    let [initial, resumed] = &requests[before..] else { anyhow::bail!("expected one provider turn and one resume") };
    assert_eq!(initial["model"], "scripted");
    assert!(initial["messages"].to_string().contains(prompt));
    let invocations = denied_invocations(world, &thread, &call).await?;
    let [invocation] = invocations.as_slice() else { anyhow::bail!("expected exactly one persisted tool decision") };
    assert_eq!(invocation["state"], "output-denied");
    assert_eq!(invocation["toolName"], "factory_read_file");
    assert_eq!(invocation["args"], json!({"path":"README.md"}));
    assert_eq!(invocation["approval"]["approved"], false);
    let reason = invocation["approval"]["reason"].as_str().filter(|reason| !reason.is_empty());
    assert!(reason.is_some_and(|reason| resumed["messages"].as_array().is_some_and(|messages| messages.iter().any(|message| {
        message["role"] == "tool" && message["tool_call_id"] == call && message["content"].to_string().contains(reason)
    }))));
    world.reload().await?;
    world.wait_text(finished).await?;
    world.gone(approval).await
}

async fn denied_invocations(world: &World, thread: &str, call: &str) -> anyhow::Result<Vec<serde_json::Value>> {
    Ok(sqlx::query_scalar("SELECT part->'toolInvocation' FROM scarlett_messages,
        LATERAL jsonb_array_elements(content::jsonb->'parts') AS part
        WHERE thread_id=$1 AND part->'toolInvocation'->>'toolCallId'=$2")
        .bind(thread).bind(call).fetch_all(&world.pool).await?)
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
