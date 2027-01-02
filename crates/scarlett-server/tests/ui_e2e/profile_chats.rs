use serde_json::json;

use crate::e2e_support::Reply;
use crate::kit::{World, button};
use crate::run_actions::create_run;

async fn open(world: &World, suffix: &str) -> anyhow::Result<()> {
    world.goto(&format!("/factories/{}/{}", world.project, suffix)).await?;
    world.settled().await
}

pub async fn chats_index(world: &World) -> anyhow::Result<()> {
    let (status, agents) = world.api("GET", Some(world.project), "/api/agents?partial=true", None).await?;
    anyhow::ensure!(status == 200, "agents returned {status}: {agents}");
    let name = agents.as_object().and_then(|entries| entries.values().find_map(|agent| agent["name"].as_str()))
        .ok_or_else(|| anyhow::anyhow!("no agent available: {agents}"))?;
    open(world, "chats").await?;
    world.wait_text("New chat").await?;
    world.wait_text(name).await
}

pub async fn profile(world: &World) -> anyhow::Result<()> {
    open(world, "profile").await?;
    world.find("//nav[@aria-label='Profile sections']//a[normalize-space(.)='Sessions']").await?;
    world.click("//nav[@aria-label='Profile sections']//a[normalize-space(.)='Sessions']").await?;
    world.wait_path(&format!("/factories/{}/profile/sessions", world.project)).await?;
    world.find("//section[@aria-label='Account sessions']/h1[normalize-space(.)='Sessions']").await?;
    let (status, response) = world.api("GET", None, "/api/v1/auth/sessions", None).await?;
    anyhow::ensure!(status == 200, "account sessions returned {status}");
    let sessions = response["sessions"].as_array().ok_or_else(|| anyhow::anyhow!("missing sessions"))?;
    if sessions.is_empty() {
        world.wait_text("No active sessions.").await?;
    } else {
        for session in sessions {
            let label = session["label"].as_str().ok_or_else(|| anyhow::anyhow!("missing session label"))?;
            world.wait_text(label).await?;
        }
    }
    Ok(())
}

pub async fn overview(world: &World) -> anyhow::Result<()> {
    let (status, account) = world.api("GET", Some(world.project), "/auth/me", None).await?;
    open(world, "profile").await?;
    if status == 200 && account["authenticated"] == true {
        let identity = account["user"]["userId"].as_str().ok_or_else(|| anyhow::anyhow!("account has no user id: {account}"))?;
        world.wait_text(identity).await?;
        world.wait_text("Profile").await
    } else if status == 404 {
        world.wait_text("Authentication is not enabled for this deployment.").await
    } else {
        anyhow::bail!("unexpected account response {status}: {account}")
    }
}

pub async fn sessions(world: &World) -> anyhow::Result<()> {
    let id = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO scarlett_auth_sessions (id, token_hash, issuer, subject, login, provider, user_agent, created_at, last_seen_at, expires_at) VALUES ($1,$2,'scarlett:local','local','session-revocation-fixture','github','browser-e2e',now(),now(),now()+interval '1 hour')")
        .bind(id).bind(vec![9_u8; 32]).execute(&world.pool).await?;
    open(world, "profile/sessions").await?;
    let row = "//section[@aria-label='Account sessions']//li[contains(.,'session-revocation-fixture')]";
    let revoke = format!("{row}//button[normalize-space(.)='Revoke']");
    world.find(&revoke).await?;
    world.fail("/api/v1/auth/sessions/cli", 403).await?;
    world.click(&revoke).await?;
    world.wait_text("Could not revoke session (HTTP 403).").await?;
    world.find(row).await?;
    world.heal().await?;
    world.click(&revoke).await?;
    world.gone(row).await?;
    world.reload().await?;
    world.find("//section[@aria-label='Account sessions']//*[normalize-space(.)='No active sessions.']").await?;
    let (status, response) = world.api("GET", Some(world.project), "/api/v1/auth/sessions", None).await?;
    anyhow::ensure!(status == 200, "sessions returned {status}");
    let sessions = response["sessions"].as_array().ok_or_else(|| anyhow::anyhow!("missing sessions"))?;
    let revoked = format!("cli:{id}");
    anyhow::ensure!(sessions.iter().all(|session| session["id"].as_str() != Some(revoked.as_str())), "revoked session remained in the API");
    Ok(())
}

pub async fn ask(world: &World) -> anyhow::Result<()> {
    let (status, _) = world.api("POST", Some(world.project), "/web/config/custom-providers", Some(&json!({
        "name": "Ask screen fixture", "url": world.provider.base(),
        "apiKey": "fixture-only", "models": ["scripted"], "check": false
    }))).await?;
    anyhow::ensure!(status == 200, "local provider registration returned {status}");
    let run = create_run(world).await?;
    let prompt = "What did the Ask screen fixture produce?";
    let reply = "Ask screen fixture returned the requested run summary.";
    world.provider.script([Reply::text(reply)]);
    open(world, "ask-scarlett").await?;
    world.click(&format!("//select[@id='ask-run']/option[@value='{run}']")).await?;
    world.fill("//*[@id='ask-prompt']", prompt).await?;
    world.click(&button("Send")).await?;
    world.find(&format!("//article[@data-role='assistant']/p[normalize-space(.)='{reply}']")).await?;
    let requests = world.provider.requests();
    anyhow::ensure!(requests.len() == 1 && requests[0]["model"] == "scripted"
        && requests[0]["messages"].as_array().is_some_and(|messages| messages.iter().any(|message|
           message["role"] == "user" && message["content"].as_str() == Some(prompt))),
        "the local provider did not receive the expected Ask turn");
    let path = format!("/api/v1/runs/{run}/sessions");
    let (status, sessions) = world.api("GET", Some(world.project), &path, None).await?;
    anyhow::ensure!(status == 200 && sessions["data"].as_array().is_some_and(|sessions|
        sessions.iter().any(|session| session["title"] == "Ask Scarlett")),
        "Ask did not persist its session against the selected run");
    Ok(())
}
