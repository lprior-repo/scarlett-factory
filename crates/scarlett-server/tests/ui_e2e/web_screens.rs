use serde_json::{json, Value};
use uuid::Uuid;

use crate::kit::{button, until, World, INSTALL_TOKEN};
use crate::run_actions::{create_run, open};

async fn post(world: &World, path: &str, body: &Value) -> anyhow::Result<Value> {
    let (status, reply) = world.api("POST", Some(world.project), path, Some(body)).await?;
    anyhow::ensure!((200..300).contains(&status), "POST {path} returned {status}: {reply}");
    Ok(reply)
}

async fn automation_run(world: &World, origin: &str) -> anyhow::Result<String> {
    let id = create_run(world).await?;
    let run_id = scarlett_runtime::api_runs::ulid_to_uuid(id.parse()?);
    let project = world.project.to_string();
    sqlx::query("INSERT INTO public.scarlett_api_automation_runs (org, project, automation_id, run_id, trigger_id, automation_name) VALUES ('local', $1, 'e2e-manual', $2, 'api', 'E2E Manual')")
        .bind(&project).bind(run_id).execute(&world.pool).await?;
    sqlx::query("INSERT INTO public.scarlett_api_run_provenance (org, project, run_id, repository, base_branch, base_commit, run_branch) VALUES ('local', $1, $2, $3, 'main', $4, 'test-run')")
        .bind(&project).bind(run_id).bind(origin).bind("0".repeat(40)).execute(&world.pool).await?;
    Ok(id)
}

pub async fn automation_detail(world: &World) -> anyhow::Result<()> {
    let orders = automation_run(world, "https://github.com/acme/orders.git").await?;
    let catalog = automation_run(world, "https://github.com/acme/catalog.git").await?;
    let orders_link = format!("//table//a[contains(@href,'/runs/{orders}')]");
    let catalog_link = format!("//table//a[contains(@href,'/runs/{catalog}')]");
    world.goto(&format!("/factories/{}/automations/e2e-manual", world.project)).await?;
    world.settled().await?;
    world.find("//h1[normalize-space(.)='E2E Manual']").await?;
    world.find("//a[normalize-space(.)='Edit']").await?;
    world.find(&orders_link).await?;
    world.find(&catalog_link).await?;
    world.click("//select[@id='run-repo']/option[@value='acme/orders']").await?;
    world.wait_path("repo=acme%2Forders").await?;
    world.find(&orders_link).await?;
    world.gone(&catalog_link).await?;
    world.click("//select[@id='run-repo']/option[@value='']").await?;
    world.find(&catalog_link).await?;
    world.find(&orders_link).await?;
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
    post(world, &format!("/api/memory/save-messages?agentId={agent}"), &json!({"messages": [{
        "id": Uuid::new_v4().to_string(), "threadId": thread, "resourceId": "screen-resource",
        "role": "assistant", "content": "Added while the chat was open"
    }]})).await?;
    let added = "//*[@aria-label='Conversation messages']//p[normalize-space(.)='Added while the chat was open']";
    world.gone(added).await?;
    world.click(&button("Reload")).await?;
    world.find(added).await?;
    world.find("//*[@aria-label='Conversation messages']//p[normalize-space(.)='A persisted screen message']").await?;
    Ok(())
}

pub async fn new_chat(world: &World) -> anyhow::Result<()> {
    let agent = world.seed("agent_id")?;
    world.goto(&format!("/factories/{}/chats/new", world.project)).await?;
    world.settled().await?;
    let option = format!("//select[@id='live-chat-agent']/option[@value='{agent}']");
    world.click(&option).await?;
    let title = "New screen conversation";
    world.fill("//*[@id='live-chat-title']", title).await?;
    world.click(&button("Create chat")).await?;
    world.find("//*[@aria-label='Conversation messages']").await?;
    let path = world.path().await?;
    let prefix = format!("/factories/{}/chats/", world.project);
    let id = path.strip_prefix(&prefix).filter(|id| !id.is_empty() && *id != "new")
        .ok_or_else(|| anyhow::anyhow!("chat creation did not open a persisted conversation"))?;
    let (status, saved) = world.api("GET", Some(world.project), &format!("/api/memory/threads/{id}"), None).await?;
    anyhow::ensure!(status == 200 && saved["title"] == title, "created chat was not saved");
    anyhow::ensure!(saved["metadata"]["scarlettChat"]["agentId"].as_str() == Some(agent.as_str()), "created chat was saved for a different agent");
    world.reload().await?;
    world.find("//*[@aria-label='Conversation messages']").await?;
    world.wait_text(title).await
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
    world.find("//main[@aria-labelledby='signin-heading']/h1[@id='signin-heading' and normalize-space(.)='Sign in to Scarlett']").await?;
    world.gone("//*[@id='live-chat-agent']").await?;
    world.heal().await?;
    world.reload().await?;
    until("the exact chat return destination", || async {
        Ok((world.path().await? == target).then_some(()))
    }).await?;
    world.find("//select[@id='live-chat-agent']").await?;
    Ok(())
}

pub async fn root_redirects_to_the_first_factory(world: &World) -> anyhow::Result<()> {
    let (status, listing) = world.api("GET", None, "/web/factory/projects", None).await?;
    anyhow::ensure!(status == 200, "factory catalog returned {status}");
    let projects = listing["projects"].as_array().ok_or_else(|| anyhow::anyhow!("missing projects"))?;
    anyhow::ensure!(projects.len() >= 2, "expected multiple redirect choices");
    let first = &projects[0];
    let id = first["id"].as_str().ok_or_else(|| anyhow::anyhow!("missing first factory ID"))?;
    let name = first["name"].as_str().ok_or_else(|| anyhow::anyhow!("missing first factory name"))?;
    let expected = format!("/factories/{id}/home");
    world.goto("/").await?;
    until("the first factory home", || async {
        Ok((world.path().await? == expected).then_some(()))
    }).await?;
    world.find(&format!("//main[contains(@class,'factory-home')]//h1[normalize-space(.)='{name}']")).await?;
    Ok(())
}

pub async fn run_detail_opens_the_run(world: &World) -> anyhow::Result<()> {
    let run = create_run(world).await?;
    open(world, &run).await?;
    world.find("//nav[@aria-label='Run views']//a[@aria-current='page' and normalize-space(.)='Overview']").await?;
    world.fail(&format!("/api/v1/runs/{run}"), 403).await?;
    world.reload().await?;
    world.find("//*[@role='alert']//h2[normalize-space(.)='Access denied']").await?;
    world.heal().await?;
    world.click("//*[@role='alert']//button[normalize-space(.)='Retry']").await?;
    world.find(&format!("//p[@class='runs-run-id' and normalize-space(.)='{run}']")).await?;
    Ok(())
}

pub async fn settings_index_redirects_to_account(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let account = format!("/factories/{project}/settings/account");
    world.goto(&format!("/factories/{project}/settings")).await?;
    until("the selected factory account settings", || async {
        Ok((world.path().await? == account).then_some(()))
    }).await?;
    world.find("//main[@class='settings-body']//dl[dt[normalize-space(.)='Account ID'] and dd[normalize-space(.)='local']]/dd[normalize-space(.)='Local user']").await?;
    world.click("//nav[@aria-label='Settings sections']//a[normalize-space(.)='Preferences']").await?;
    world.wait_path(&format!("/factories/{project}/settings/preferences")).await?;
    let theme = "//*[@id='settings-theme']";
    let before = world.value(theme).await?;
    let selected = if before == "dark" { "light" } else { "dark" };
    world.click(&format!("//select[@id='settings-theme']/option[@value='{selected}']")).await?;
    world.reload().await?;
    until("the persisted preference", || async {
        Ok((world.value(theme).await? == selected).then_some(()))
    }).await?;
    Ok(())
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
    const SOURCE: &str = "version: scarlett/v1\nname: e2e-quick\nwhen:\n  manual: {}\nsteps:\n  - id: start\n    step: noop\n";
    let version = post(world, "/api/v1/workflow-versions", &json!({
        "entrypoint": "e2e-quick.yaml",
        "files": {"e2e-quick.yaml": SOURCE},
        "workflow_dependencies": {}
    })).await?;
    let version_id = version["workflow_version_id"].as_str()
        .ok_or_else(|| anyhow::anyhow!("version registration returned no version ID"))?;
    let project = world.project;
    let title = "Start screen registered version";
    let start = format!("/factories/{project}/start");
    world.goto(&start).await?;
    world.settled().await?;
    world.wait_text("Select a workflow to configure and start a run.").await?;
    let selected = "//nav[@aria-label='Workflows']//a[contains(@href,'workflow_id=e2e-quick')]";
    world.fail("/api/v1/workflows/e2e-quick", 403).await?;
    world.click(selected).await?;
    world.find(&format!("{selected}[@aria-current='page']")).await?;
    let forbidden = "//*[@data-problem='forbidden']";
    world.find(forbidden).await?;
    world.gone("//section[@aria-label='Start a run']").await?;
    world.heal().await?;
    world.click(&format!("{forbidden}//button[normalize-space(.)='Retry']")).await?;
    world.find("//section[@aria-label='Start a run']//p[normalize-space(.)='Source: e2e-quick.yaml']").await?;
    world.fill("//*[@id='live-start-title']", title).await?;
    world.fill("//*[@id='live-start-inputs']", "{}").await?;
    let mark = world.mark().await?;
    world.click("//section[@aria-label='Start a run']//button[normalize-space(.)='Start run']").await?;
    let prefix = format!("/factories/{project}/runs/");
    let run = until("the created run route", || async {
        Ok(world.path().await?.strip_prefix(&prefix)
            .and_then(|suffix| suffix.split('?').next())
            .filter(|id| !id.is_empty() && !id.contains('/')).map(str::to_owned))
    }).await?;
    world.find(&format!("//main[@class='runs-run-shell']//h1[normalize-space(.)='{title}']")).await?;
    anyhow::ensure!(world.sent(mark, "POST", "/api/v1/runs").await? == 1, "expected one run submission");
    let (status, state) = world.api("GET", Some(project), &format!("/api/v1/runs/{run}/state"), None).await?;
    anyhow::ensure!(status == 200 && state["title"] == title && state["spec"]["workflow_version_id"] == version_id,
        "submitted run did not retain its selected workflow version and title");
    Ok(())
}

pub async fn home_lists_factory_actions(world: &World) -> anyhow::Result<()> {
    let run = create_run(world).await?;
    let home = format!("/factories/{}/home", world.project);
    world.goto(&home).await?;
    world.settled().await?;
    world.find("//main[contains(@class,'factory-home')]//h1").await?;
    world.find("//nav[@aria-label='Factory actions']//a[normalize-space(.)='Start a run']").await?;
    world.find("//section[@class='factory-home-runs']//h2[normalize-space(.)='Recent runs']").await?;
    world.fail("/api/v1/runs?", 403).await?;
    world.reload().await?;
    let forbidden = "//section[@class='factory-home-runs']//*[@data-problem='forbidden']";
    world.find(forbidden).await?;
    world.gone(&format!("//section[@class='factory-home-runs']//a[contains(@href,'/runs/{run}')]")).await?;
    world.heal().await?;
    world.click(&format!("{forbidden}//button[normalize-space(.)='Retry']")).await?;
    world.click(&format!("//section[@class='factory-home-runs']//a[contains(@href,'/runs/{run}')]")).await?;
    world.wait_path(&format!("/runs/{run}")).await?;
    world.find(&format!("//p[@class='runs-run-id' and normalize-space(.)='{run}']")).await?;
    Ok(())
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
    let thread = Uuid::new_v4().to_string();
    post(world, &format!("/api/memory/threads?agentId={agent}"), &json!({
        "threadId": thread, "resourceId": "playground-screen", "title": "Playground conversation",
        "metadata": {"scarlettChat": {"agentId": agent}}
    })).await?;
    post(world, &format!("/api/memory/save-messages?agentId={agent}"), &json!({"messages": [{
        "id": Uuid::new_v4().to_string(), "threadId": thread, "resourceId": "playground-screen",
        "role": "user", "content": "Persisted playground conversation text"
    }]})).await?;
    world.goto(&format!("/agents/{agent}/threads/{thread}?project={}", world.project)).await?;
    world.settled().await?;
    world.wait_text("E2E Agent").await?;
    world.find("//nav[@aria-label='Agent sections']").await?;
    world.find("//*[@aria-label='Conversation messages']//p[normalize-space(.)='Persisted playground conversation text']").await?;
    world.find("//textarea[@id='live-chat-prompt']").await?;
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
    let row = "//section[contains(@class,'screen-mcps')]//tr[td/code[contains(.,'/api/mcp/scarlett')]]//a[normalize-space(.)='Scarlett']";
    world.find(row).await?;
    world.fill("//*[@id='mcp-server-search']", "no-such-mcp-server").await?;
    world.wait_text("No MCP Servers match your search").await?;
    world.gone(row).await?;
    world.fill("//*[@id='mcp-server-search']", "Scarlett").await?;
    world.click(row).await?;
    world.wait_path("/mcps/scarlett").await?;
    world.find("//section[contains(@class,'screen-mcp-server')]//h1[normalize-space(.)='Scarlett']").await?;
    world.find("//tr//a[contains(@href,'tool=list_agents')]").await?;
    Ok(())
}

pub async fn processor_executes_selected_phase(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let processor = format!("/factories/{project}/processors/personal-data-filter");
    world.goto(&format!("/factories/{project}/processors")).await?;
    world.click(&format!("//table//a[@href='{processor}']")).await?;
    world.wait_path(&processor).await?;
    world.click("//select[@id='processor-phase']/option[@value='input']").await?;
    world.fill("//*[@id='processor-message']", "Contact fixture-private for details").await?;
    world.fill("//*[@id='processor-config']", r#"{"patterns":["fixture-private"]}"#).await?;
    world.click(&button("Run processor")).await?;
    world.find("//section[@class='screen-processor-result']//pre[contains(.,'Contact [REDACTED] for details')]").await?;
    Ok(())
}
