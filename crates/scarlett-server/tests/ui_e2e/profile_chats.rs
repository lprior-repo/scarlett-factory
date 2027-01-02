use crate::kit::World;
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
    world.wait_path("/profile/sessions").await?;
    world.wait_text("Sessions").await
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
    let (status, response) = world.api("GET", Some(world.project), "/api/v1/auth/sessions", None).await?;
    anyhow::ensure!(status == 200, "sessions returned {status}: {response}");
    let sessions = response["sessions"].as_array().ok_or_else(|| anyhow::anyhow!("missing sessions: {response}"))?;
    open(world, "profile/sessions").await?;
    world.wait_text("Sessions").await?;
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

pub async fn ask(world: &World) -> anyhow::Result<()> {
    let run = create_run(world).await?;
    open(world, "ask-scarlett").await?;
    world.wait_text("Ask Scarlett").await?;
    world.find(&format!("//select[@id='ask-run']/option[@value='{run}']")).await?;
    Ok(())
}
