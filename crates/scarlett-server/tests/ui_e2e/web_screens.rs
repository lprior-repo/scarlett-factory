use serde_json::{json, Value};
use uuid::Uuid;

use crate::kit::{button, until, World, INSTALL_TOKEN};
use crate::run_actions::{create_run, open};

async fn post(world: &World, path: &str, body: &Value) -> anyhow::Result<Value> {
    let (status, reply) = world.api("POST", Some(world.project), path, Some(body)).await?;
    anyhow::ensure!((200..300).contains(&status), "POST {path} returned {status}: {reply}");
    Ok(reply)
}

pub async fn automation_detail(world: &World) -> anyhow::Result<()> {
    let id = crate::run_actions::create_run(world).await?;
    let run_id = Uuid::parse_str(&id)?;
    sqlx::query("INSERT INTO public.scarlett_api_automation_runs (org, project, automation_id, run_id, trigger_id, automation_name) VALUES ('local', $1, 'e2e-manual', $2, 'api', 'E2E Manual')")
        .bind(world.project.to_string()).bind(run_id).execute(&world.pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_run_provenance (org, project, run_id, repository, base_branch, base_commit, run_branch) VALUES ('local', $1, $2, 'acme/orders', 'main', $3, 'test-run')")
        .bind(world.project.to_string()).bind(run_id).bind("0".repeat(40)).execute(&world.pool).await?;
    world.goto(&format!("/factories/{}/automations/e2e-manual", world.project)).await?;
    world.settled().await?;
    world.wait_text("E2E Manual").await?;
    world.wait_text("acme/orders").await?;
    world.find("//a[normalize-space(.)='Edit']").await?;
    world.find(&format!("//a[contains(@href,'/runs/{id}')]")).await?;
    world.find("//select[@id='run-repo']/option[@value='acme/orders']").await?;
    Ok(())
}

pub async fn chat_detail(world: &World) -> anyhow::Result<()> {
    let agent = world.seed("agent_id")?;
    let thread = Uuid::new_v4().to_string();
    post(world, &format!("/api/memory/threads?agentId={agent}"), &json!({
        "threadId": thread, "resourceId": "screen-resource", "title": "Screen conversation",
        "metadata": {"scarlettChat": {"agentId": agent}}
    })).await?;
    post(world, &format!("/api/memory/save-messages?agentId={agent}"), &json!({"messages": [{
        "id": Uuid::new_v4().to_string(), "threadId": thread, "resourceId": "screen-resource",
        "role": "user", "content": "A persisted screen message"
    }]})).await?;
    world.goto(&format!("/factories/{}/chats/{thread}", world.project)).await?;
    world.settled().await?;
    world.wait_text("Screen conversation").await?;
    world.find("//*[@aria-label='Conversation messages']//*[contains(text(),'A persisted screen message')]").await?;
    world.find("//textarea[@id='live-chat-prompt']").await?;
    world.find(&button("Reload")).await?;
    Ok(())
}

pub async fn new_chat(world: &World) -> anyhow::Result<()> {
    let agent = world.seed("agent_id")?;
    world.goto(&format!("/factories/{}/chats/new", world.project)).await?;
    world.settled().await?;
    world.find(&format!("//select[@id='live-chat-agent']/option[@value='{agent}']")).await?;
    world.fill("//*[@id='live-chat-title']", "New screen conversation").await?;
    world.click(&button("Create chat")).await?;
    world.wait_text("New screen conversation").await?;
    world.find("//*[@aria-label='Conversation messages']").await?;
    Ok(())
}

pub async fn insights(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    post(world, &format!("/api/v1/insights/queries?projectId={project}"), &json!({
        "name": "Screen saved query", "sql": "select 1"
    })).await?;
    world.goto(&format!("/factories/{project}/insights")).await?;
    world.settled().await?;
    world.wait_text("Screen saved query").await?;
    world.fail("/insights/queries", 500).await?;
    world.reload().await?;
    world.wait_text("Could not load saved queries:").await?;
    world.heal().await?;
    world.click(&button("Retry saved queries")).await?;
    world.wait_text("Screen saved query").await?;
    world.find("//nav[@aria-label='Insights queries']//a[normalize-space(.)='New Query']").await?;
    Ok(())
}

pub async fn signin(world: &World) -> anyhow::Result<()> {
    let target = format!("/factories/{}/chats/new", world.project);
    world.goto("/").await?;
    world.fail("/auth/me", 401).await?;
    world.goto(&format!("/signin?returnTo=%2Ffactories%2F{}%2Fchats%2Fnew", world.project)).await?;
    world.wait_text("Sign in to Scarlett").await?;
    world.find("//main[@aria-labelledby='signin-heading']/h1[@id='signin-heading' and normalize-space(.)='Sign in to Scarlett']").await?;
    world.find("//a[@href='/auth/github/connect' and normalize-space(.)='Sign in with GitHub']").await?;
    world.heal().await?;
    world.reload().await?;
    world.wait_path(&target).await?;
    world.wait_text("New chat").await
}

pub async fn root_redirects_to_the_first_factory(world: &World) -> anyhow::Result<()> {
    world.goto("/").await?;
    until("the first factory", || async {
        let path = world.path().await?;
        Ok(path.starts_with("/factories/").then_some(()))
    })
    .await?;
    world.settled().await?;
    world.wait_no_text("Loading factories").await
}

pub async fn run_detail_opens_the_run(world: &World) -> anyhow::Result<()> {
    let run = create_run(world).await?;
    open(world, &run).await?;
    world.wait_text(&run).await?;
    world.find("//a[normalize-space(.)='Overview']").await?;
    Ok(())
}

pub async fn settings_index_redirects_to_account(world: &World) -> anyhow::Result<()> {
    world.goto(&format!("/factories/{}/settings", world.project)).await?;
    world.wait_path("/settings/account").await?;
    world.settled().await?;
    world.wait_text("Preferences").await?;
    world.find("//select[@id='settings-theme']").await?;
    world.wait_text("Your signed-in identity for this Scarlett deployment.").await
}

pub async fn setup_welcome_opens_the_server_step(world: &World) -> anyhow::Result<()> {
    world.goto(&format!("/install/welcome?token={INSTALL_TOKEN}")).await?;
    world.settled().await?;
    world.click("//a[normalize-space(.)='Start setup']").await?;
    until("the server step", || async {
        Ok(world.path().await?.contains("/install/server").then_some(()))
    })
    .await?;
    world.find("//*[@data-testid='install-server']").await?;
    world.find("//*[@id='canonical_url']").await?;
    Ok(())
}

pub async fn start_selects_a_workflow(world: &World) -> anyhow::Result<()> {
    world.goto(&format!("/factories/{}/start", world.project)).await?;
    world.settled().await?;
    world.wait_text("Select a workflow to configure and start a run.").await?;
    world.click("//nav[@aria-label='Workflows']//a[contains(@href,'workflow_id=e2e-quick')]").await?;
    world.find("//section[@aria-label='Start a run']").await?;
    world.find("//*[@id='live-start-title']").await?;
    world.find("//*[@id='live-start-inputs']").await?;
    Ok(())
}

pub async fn home_lists_factory_actions(world: &World) -> anyhow::Result<()> {
    world.goto(&format!("/factories/{}/home", world.project)).await?;
    world.settled().await?;
    world.find("//main[contains(@class,'factory-home')]//h1").await?;
    world.find("//nav[@aria-label='Factory actions']//a[normalize-space(.)='Start a run']").await?;
    world.wait_text("Recent runs").await
}

pub async fn playground_agents_list_and_open(world: &World) -> anyhow::Result<()> {
    let agent = world.seed("agent_id")?;
    world.goto(&format!("/agents?project={}", world.project)).await?;
    world.settled().await?;
    world.wait_text("E2E Agent").await?;
    world.click("//a[normalize-space(.)='E2E Agent']").await?;
    until("the agent index", || async {
        Ok(world.path().await?.contains(&format!("/agents/{agent}")).then_some(()))
    })
    .await?;
    world.settled().await?;
    world.find("//nav[@aria-label='Agent sections']").await?;
    world.wait_text("E2E Agent").await
}

pub async fn playground_agent_detail_loads(world: &World) -> anyhow::Result<()> {
    let agent = world.seed("agent_id")?;
    world.goto(&format!("/agents/{agent}/overview?project={}", world.project)).await?;
    world.settled().await?;
    world.wait_text("E2E Agent").await?;
    world.find("//nav[@aria-label='Agent sections']").await?;
    world.find("//h2[normalize-space(.)='Overview']").await?;
    Ok(())
}

pub async fn playground_thread_loads(world: &World) -> anyhow::Result<()> {
    let agent = world.seed("agent_id")?;
    let thread = world.seed("thread_id")?;
    world.goto(&format!("/agents/{agent}/threads/{thread}?project={}", world.project)).await?;
    world.settled().await?;
    world.wait_text("E2E Agent").await?;
    world.find("//nav[@aria-label='Agent sections']").await?;
    world.find("//*[@aria-label='Conversation messages' or @id='live-chat-prompt']").await?;
    Ok(())
}

pub async fn dataset_item_versions_loads(world: &World) -> anyhow::Result<()> {
    let dataset = world.seed("dataset_id")?;
    let item = world.seed("item_id")?;
    world.goto(&format!("/factories/{}/datasets/{dataset}/items/{item}/versions", world.project)).await?;
    world.settled().await?;
    world.find("//main[@data-testid='item-versions-page']//h1[normalize-space(.)='Item Version History']").await?;
    world.find("//select[@id='item-version']").await?;
    Ok(())
}

pub async fn dataset_versions_loads(world: &World) -> anyhow::Result<()> {
    let dataset = world.seed("dataset_id")?;
    world.goto(&format!("/factories/{}/datasets/{dataset}/versions", world.project)).await?;
    world.settled().await?;
    world.find("//main[@data-testid='dataset-versions-page']//h1[normalize-space(.)='Versions']").await?;
    world.find("//a[normalize-space(.)='Back to dataset']").await?;
    Ok(())
}

pub async fn integrations_loads(world: &World) -> anyhow::Result<()> {
    world.goto(&format!("/factories/{}/integrations", world.project)).await?;
    world.settled().await?;
    world.find("//h1[normalize-space(.)='Integrations']").await?;
    world.wait_text("Existing connections").await
}

pub async fn mcp_servers_loads(world: &World) -> anyhow::Result<()> {
    world.goto(&format!("/factories/{}/mcps", world.project)).await?;
    world.settled().await?;
    world.find("//section[contains(@class,'screen-mcps')]//h1[normalize-space(.)='MCP Servers']").await?;
    Ok(())
}
