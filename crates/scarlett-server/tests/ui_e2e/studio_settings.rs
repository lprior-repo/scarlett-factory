use crate::kit::{button, World};

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

pub async fn studio_settings_save_connection(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/studio/settings"))
        .await?;
    world.settled().await?;
    world.wait_text("Scarlett connection").await?;
    world.find(&by_id("scarlett-instance-url")).await?;
    world.wait_text("No request headers").await?;

    world.fill(&by_id("scarlett-instance-url"), "   ").await?;
    world.click(&button("Save changes")).await?;
    world.wait_text("Enter the server URL").await?;

    world
        .fill(&by_id("scarlett-instance-url"), " http://localhost:4111 ")
        .await?;
    world
        .fill(&by_id("scarlett-api-prefix"), " /custom-api ")
        .await?;
    world.click(&button("Add header")).await?;
    world.find(&by_id("header-name-0")).await?;
    world.fill(&by_id("header-name-0"), " X-E2E ").await?;
    world.fill(&by_id("header-value-0"), "yes").await?;
    world.wait_text("Unsaved changes").await?;
    world.click(&button("Discard")).await?;
    world.wait_no_text("Unsaved changes").await?;
    anyhow::ensure!(
        world.value(&by_id("scarlett-instance-url")).await?.is_empty(),
        "Discard must restore the saved (empty) connection"
    );

    world
        .fill(&by_id("scarlett-instance-url"), " http://localhost:4111 ")
        .await?;
    world
        .fill(&by_id("scarlett-api-prefix"), " /custom-api ")
        .await?;
    world.click(&button("Add header")).await?;
    world.find(&by_id("header-name-0")).await?;
    world.fill(&by_id("header-name-0"), " X-E2E ").await?;
    world.fill(&by_id("header-value-0"), "yes").await?;
    world.click(&button("Save changes")).await?;
    world.wait_text("Connection saved").await?;
    world.wait_no_text("Unsaved changes").await?;
    anyhow::ensure!(
        world.value(&by_id("scarlett-instance-url")).await? == "http://localhost:4111",
        "saved values are trimmed"
    );
    anyhow::ensure!(
        world.value(&by_id("scarlett-api-prefix")).await? == "/custom-api",
        "api prefix is trimmed"
    );
    anyhow::ensure!(
        world.value(&by_id("header-name-0")).await? == "X-E2E",
        "header name is trimmed"
    );

    world.click(&button("Remove X-E2E")).await?;
    world.wait_text("No request headers").await?;
    world.wait_text("Unsaved changes").await?;
    world.click(&button("Save changes")).await?;
    world.wait_text("Connection saved").await?;

    world.reload().await?;
    world.settled().await?;
    world.wait_text("Scarlett connection").await?;
    anyhow::ensure!(
        world.value(&by_id("scarlett-instance-url")).await? == "http://localhost:4111",
        "connection survives a reload"
    );
    anyhow::ensure!(
        world.value(&by_id("scarlett-api-prefix")).await? == "/custom-api",
        "api prefix survives a reload"
    );
    world.wait_text("No request headers").await?;

    world
        .click(&format!("//input[@name='theme' and @value='dark']"))
        .await?;
    world
        .find(&format!(
            "//input[@name='theme' and @value='dark'][@checked]"
        ))
        .await?;
    world
        .click(&format!("//input[@name='theme' and @value='system']"))
        .await?;
    world
        .find(&format!(
            "//input[@name='theme' and @value='system'][@checked]"
        ))
        .await?;
    Ok(())
}

pub async fn studio_resources_lists_cards(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/studio/resources"))
        .await?;
    world.settled().await?;
    world.wait_text("Scarlett APIs").await?;
    for title in [
        "Documentation",
        "Github",
        "Community",
        "Share with your team",
        "Talk to our Sales team",
    ] {
        world.wait_text(title).await?;
    }
    let external = world
        .count("//a[@target='_blank' and contains(@class,'s9-resource-card')]")
        .await?;
    anyhow::ensure!(
        external == 5,
        "five external resource cards, got {external}"
    );
    Ok(())
}
