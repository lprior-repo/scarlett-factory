use crate::kit::{button, World};

pub async fn runs_list_empty_and_server_error_offer_retry(world: &World) -> anyhow::Result<()> {
    let list = format!("/factories/{}/fabro/runs", world.empty);
    world.goto(&list).await?;
    world.settled().await?;
    world.wait_text("Your runs will appear here.").await?;

    world.fail("/api/v1/runs", 500).await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("Couldn't load runs").await?;
    world.wait_no_text("Your runs will appear here.").await?;
    world.find(&button("Retry")).await?;
    world.heal().await?;
    world.click(&button("Retry")).await?;
    world.wait_text("Your runs will appear here.").await
}

pub async fn runs_list_lost_connection_offers_retry(world: &World) -> anyhow::Result<()> {
    let list = format!("/factories/{}/fabro/runs", world.empty);
    world.goto(&list).await?;
    world.settled().await?;
    world.block("*/api/v1/runs*").await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("Couldn't load runs").await?;
    world.wait_no_text("Your runs will appear here.").await?;
    world.find(&button("Retry")).await?;
    world.unblock().await?;
    world.click(&button("Retry")).await?;
    world.wait_text("Your runs will appear here.").await
}

pub async fn agents_list_empty_and_server_error_offer_retry(world: &World) -> anyhow::Result<()> {
    let page = format!("/agent-builder/agents?project={}", world.empty);
    world.goto(&page).await?;
    world.settled().await?;
    world.wait_text("No agents yet").await?;

    world.fail("/api/stored/agents", 500).await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("Failed to load agents").await?;
    world.wait_no_text("No agents yet").await?;
    world.heal().await?;
    world.click(&button("Retry")).await?;
    world.wait_text("No agents yet").await
}

pub async fn workflows_list_server_error_offers_no_empty_list(world: &World) -> anyhow::Result<()> {
    world.goto("/workflows").await?;
    world.settled().await?;
    world.wait_text("e2e-slow").await?;

    world.fail("/api/workflows", 500).await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("Could not load workflows").await?;
    world.wait_no_text("No workflows found.").await?;
    world.heal().await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("e2e-slow").await
}
