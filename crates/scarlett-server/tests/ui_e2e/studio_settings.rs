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
    const OPENAPI: &str = "/api/openapi.json";
    let (status, spec) = world.api("GET", None, OPENAPI, None).await?;
    anyhow::ensure!(status == 200, "API discovery returned {status}");
    let count = spec["paths"].as_object().map_or(0, |paths| paths.len());
    anyhow::ensure!(count > 0, "deployed API reference advertises no paths");
    let available = format!("{count} REST API paths available.");
    world.wait_text(&available).await?;
    world.fail(OPENAPI, 403).await?;
    world.reload().await?;
    world.wait_text("You don't have access to this").await?;
    world.wait_no_text(&available).await?;
    world.heal().await?;
    world.click(&button("Retry")).await?;
    world.wait_text(&available).await?;
    world.click("//a[@href='/swagger-ui' and not(@target)]/strong[normalize-space(.)='Scarlett APIs']").await?;
    world.wait_path("/swagger-ui").await?;
    world.find("//a[@href='/api/openapi.json']").await?;
    Ok(())
}
