use serde_json::{json, Value};
use uuid::Uuid;

use crate::kit::{button, World};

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
