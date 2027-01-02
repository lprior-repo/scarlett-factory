use serde_json::{json, Value};

use crate::kit::{World, button, until};

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

fn labelled(label: &str) -> String {
    format!("//*[@aria-label='{label}']")
}

fn testid(id: &str) -> String {
    format!("//*[@data-testid='{id}']")
}

fn submit(label: &str) -> String {
    format!("//form//button[@type='submit' and normalize-space(.)='{label}']")
}

fn dialog_button(name: &str) -> String {
    format!("//dialog//button[normalize-space(.)='{name}']")
}

fn menu_item(name: &str) -> String {
    format!("//*[@role='menuitem' and normalize-space(.)='{name}']")
}

async fn call(
    world: &World,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<(u16, Value)> {
    world
        .api(method, Some(world.project), path, body.as_ref())
        .await
}

async fn ok(world: &World, method: &str, path: &str, body: Option<Value>) -> anyhow::Result<Value> {
    let (status, reply) = call(world, method, path, body).await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "{method} {path} answered {status}: {reply}"
    );
    Ok(reply)
}

pub async fn seed(world: &mut World) -> Vec<String> {
    let mut notes = Vec::new();
    match ok(
        world,
        "POST",
        "/api/v1/variables",
        Some(json!({"name": "E2E_SEEDED", "value": "seeded value", "description": "seeded"})),
    )
    .await
    {
        Ok(_) => {
            world
                .ids
                .insert("variable_name".into(), "E2E_SEEDED".into());
        }
        Err(error) => notes.push(format!("seed variable: {error:#}")),
    }
    if let Err(error) = ok(
        world,
        "POST",
        "/api/v1/secrets",
        Some(json!({"name": "E2E_SEEDED_TOKEN", "value": "s3cret", "type": "token"})),
    )
    .await
    {
        notes.push(format!("seed secret: {error:#}"));
    }
    match ok(
        world,
        "POST",
        "/api/stored/skills",
        Some(json!({
            "id": "e2e-skill",
            "name": "E2E Skill",
            "description": "seeded skill",
            "instructions": "Say hello.",
            "visibility": "public",
            "files": []
        })),
    )
    .await
    {
        Ok(_) => {
            world.ids.insert("skill_id".into(), "e2e-skill".into());
        }
        Err(error) => notes.push(format!("seed skill: {error:#}")),
    }
    notes
}

pub async fn variables_create_edit_and_delete(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let base = format!("/factories/{project}/settings/variables");
    world.goto(&base).await?;
    world.settled().await?;
    world.wait_text("E2E_SEEDED").await?;
    world.wait_text("seeded value").await?;
    world
        .click("//a[normalize-space(.)='New variable']")
        .await?;
    world.wait_path("/variables/new").await?;
    world
        .fill(&labelled("Variable name"), "E2E_CREATED")
        .await?;
    world.fill(&labelled("Variable value"), "first").await?;
    world
        .fill(&labelled("Variable description"), "made in the browser")
        .await?;
    let mark = world.mark().await?;
    world.click(&submit("Save variable")).await?;
    world.wait_text("E2E_CREATED").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/v1/variables").await? == 1,
        "saving must send one create request"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("first").await?;

    world.click(&labelled("Actions for E2E_CREATED")).await?;
    world.click(&menu_item("Edit")).await?;
    world.wait_path("/E2E_CREATED/edit").await?;
    world.wait_text("Edit variable").await?;
    world.fill(&labelled("Variable value"), "second").await?;
    world.click(&submit("Save changes")).await?;
    world.wait_path("/settings/variables").await?;
    world.wait_text("second").await?;
    world.wait_no_text("first").await?;

    world.click(&labelled("Actions for E2E_CREATED")).await?;
    world.click(&menu_item("Delete")).await?;
    world.wait_text("Delete variable").await?;
    world.click(&dialog_button("Cancel")).await?;
    world.wait_no_text("Delete variable").await?;
    world.wait_text("E2E_CREATED").await?;
    world.click(&labelled("Actions for E2E_CREATED")).await?;
    world.click(&menu_item("Delete")).await?;
    world.click(&dialog_button("Delete")).await?;
    until("the variable to disappear", || async move {
        Ok((world.count("//*[normalize-space(.)='E2E_CREATED']").await? == 0).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_no_text("E2E_CREATED").await?;
    world.wait_text("E2E_SEEDED").await
}

pub async fn variable_saved_under_an_existing_name_replaces_it(
    world: &World,
) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/settings/variables/new"))
        .await?;
    world.settled().await?;
    world.fill(&labelled("Variable name"), "E2E_SEEDED").await?;
    world
        .fill(&labelled("Variable value"), "replaced value")
        .await?;
    let mark = world.mark().await?;
    world.click(&submit("Save variable")).await?;
    world.wait_path("/settings/variables").await?;
    world.wait_text("replaced value").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/v1/variables").await? == 1,
        "saving must send one create request"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("replaced value").await?;
    world.wait_no_text("seeded value").await?;
    anyhow::ensure!(
        world.count("//*[normalize-space(.)='E2E_SEEDED']").await? == 1,
        "an existing name must be replaced, not listed twice"
    );
    Ok(())
}

pub async fn secrets_create_and_delete(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let base = format!("/factories/{project}/settings/secrets");
    world.goto(&base).await?;
    world.settled().await?;
    world.wait_text("E2E_SEEDED_TOKEN").await?;
    anyhow::ensure!(
        !world.body_text().await?.contains("s3cret"),
        "a stored secret value must never be shown"
    );
    world.click("//a[normalize-space(.)='New secret']").await?;
    world.wait_path("/secrets/new").await?;
    world.fill(&labelled("Name"), "E2E_NEW_TOKEN").await?;
    world.fill(&labelled("Secret value"), "hunter2").await?;
    world
        .fill(&labelled("Secret description"), "made in the browser")
        .await?;
    let mark = world.mark().await?;
    world.click(&submit("Save secret")).await?;
    world.wait_text("E2E_NEW_TOKEN").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/v1/secrets").await? == 1,
        "saving must send one create request"
    );
    anyhow::ensure!(
        !world.body_text().await?.contains("hunter2"),
        "a saved secret value must never be shown"
    );
    world
        .click(&labelled("Delete secret E2E_NEW_TOKEN"))
        .await?;
    world.wait_text("Delete secret").await?;
    world.click(&dialog_button("Delete")).await?;
    until("the secret to disappear", || async move {
        Ok((world
            .count("//*[normalize-space(.)='E2E_NEW_TOKEN']")
            .await?
            == 0)
            .then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_no_text("E2E_NEW_TOKEN").await?;
    world.wait_text("E2E_SEEDED_TOKEN").await
}

pub async fn secret_file_type_asks_for_a_path(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/settings/secrets/new"))
        .await?;
    world.settled().await?;
    world
        .click(&format!("{}/option[@value='file']", labelled("Type")))
        .await?;
    world.wait_text("Destination path").await?;
    world
        .wait_no_text("Environment variable name exposed to runs")
        .await
}

pub async fn skill_is_created_edited_and_deleted(world: &World) -> anyhow::Result<()> {
    world.goto("/agent-builder/skills/create").await?;
    world.settled().await?;
    world
        .fill(
            &testid("new-skill-prompt"),
            "Summarize articles into bullets",
        )
        .await?;
    let mark = world.mark().await?;
    world.click(&testid("new-skill-submit")).await?;
    world.wait_path("/edit").await?;
    let edit_path = world.path().await?;
    until(
        "the builder chat to receive the starter message",
        || async move {
            Ok((world
                .sent(mark, "POST", "/api/agents/builder-agent/send-message")
                .await?
                >= 1)
                .then_some(()))
        },
    )
    .await?;
    world.wait_text("Summarize articles into bullets").await?;
    world.find("//*[@data-role='assistant']").await?;
    world.find(&by_id("skill-name")).await?;
    world
        .fill(&by_id("skill-name"), "E2E Browser Skill")
        .await?;
    world
        .fill(&by_id("skill-instructions"), "Always answer in bullets.")
        .await?;
    world.find(&testid("skill-builder-autosave-saved")).await?;
    world.reload().await?;
    world.settled().await?;
    anyhow::ensure!(
        world.path().await? == edit_path,
        "reload changed the address"
    );
    until("the saved name to come back", || async move {
        Ok((world.value(&by_id("skill-name")).await? == "E2E Browser Skill").then_some(()))
    })
    .await?;
    world.goto("/agent-builder/skills").await?;
    world.settled().await?;
    world.wait_text("E2E Browser Skill").await?;
    world.goto(&edit_path).await?;
    world.settled().await?;
    world.click(&testid("skill-builder-delete-skill")).await?;
    world
        .find(&testid("skill-builder-delete-skill-dialog"))
        .await?;
    world
        .click(&testid("skill-builder-delete-skill-confirm"))
        .await?;
    world.wait_path("/agent-builder/skills").await?;
    world.settled().await?;
    world.wait_no_text("E2E Browser Skill").await
}

pub async fn skill_view_copies_into_a_new_skill(world: &World) -> anyhow::Result<()> {
    world.goto("/agent-builder/skills/e2e-skill/view").await?;
    world.settled().await?;
    world.wait_text("E2E Skill").await?;
    world.wait_text("Say hello.").await?;
    world.click(&testid("copy-skill-button")).await?;
    world
        .fill(&testid("copy-skill-name-input"), "E2E Skill Copy")
        .await?;
    let mark = world.mark().await?;
    world.click(&testid("copy-skill-confirm")).await?;
    world.wait_path("/edit").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/stored/skills").await? == 1,
        "copying must send one create request"
    );
    let copy_path = world.path().await?;
    anyhow::ensure!(
        !copy_path.contains("e2e-skill"),
        "the copy must have a new id"
    );
    world.reload().await?;
    world.settled().await?;
    anyhow::ensure!(
        world.path().await? == copy_path,
        "reload changed the address"
    );
    until("the copied name and instructions", || async move {
        Ok(
            (world.value(&by_id("skill-name")).await? == "E2E Skill Copy"
                && world.value(&by_id("skill-instructions")).await? == "Say hello.")
                .then_some(()),
        )
    })
    .await?;
    world.goto("/agent-builder/skills/e2e-skill/view").await?;
    world.settled().await?;
    world.wait_text("E2E Skill").await?;
    world.wait_text("Say hello.").await
}

pub async fn seed_infrastructure(world: &mut World) -> Vec<String> {
    let mut notes = Vec::new();
    let server = json!({
        "id": "e2e-mcp",
        "display_name": "E2E MCP",
        "transport": {"type": "stdio", "command": ["echo", "hi"], "env": {}},
        "startup_timeout_secs": 10,
        "tool_timeout_secs": 10
    });
    match ok(world, "POST", "/api/v1/mcp-servers", Some(server)).await {
        Ok(_) => {
            world.ids.insert("mcp_id".into(), "e2e-mcp".into());
        }
        Err(error) => notes.push(format!("seed mcp server: {error:#}")),
    }
    world.ids.insert("environment_id".into(), "e2e-env".into());
    notes
}

pub async fn environment_create_edit_and_delete(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let base = format!("/factories/{project}/settings/environments");
    world.goto(&base).await?;
    world.settled().await?;
    world.wait_text("e2e-env").await?;
    world
        .click("//button[starts-with(normalize-space(.),'New environment')]")
        .await?;
    world.click("//*[@role='menuitem']").await?;
    world.wait_path("/environments/new").await?;
    world.fill(&labelled("Environment ID"), "e2e-made").await?;
    world.fill(&labelled("Image reference"), "alpine:3").await?;
    let mark = world.mark().await?;
    world.click(&submit("Create environment")).await?;
    world.wait_text("e2e-made").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/v1/environments").await? == 1,
        "saving must send one create request"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("alpine:3").await?;

    world.click(&labelled("Actions for e2e-made")).await?;
    world.click(&menu_item("Edit")).await?;
    world.wait_path("/e2e-made/edit").await?;
    world
        .fill(&labelled("Image reference"), "alpine:3.20")
        .await?;
    let mark = world.mark().await?;
    world.click(&submit("Save changes")).await?;
    world.wait_path("/settings/environments").await?;
    world.wait_text("alpine:3.20").await?;
    anyhow::ensure!(
        world.sent(mark, "PUT", "/api/v1/environments/").await? == 1,
        "saving must send one replace request"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("alpine:3.20").await?;

    world.click(&labelled("Actions for e2e-made")).await?;
    world.click(&menu_item("Delete")).await?;
    world.wait_text("Delete environment").await?;
    world.click(&dialog_button("Cancel")).await?;
    world.wait_no_text("Delete environment").await?;
    world.click(&labelled("Actions for e2e-made")).await?;
    world.click(&menu_item("Delete")).await?;
    world.click(&dialog_button("Delete")).await?;
    until("the environment to disappear", || async move {
        Ok((world.count("//*[normalize-space(.)='e2e-made']").await? == 0).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_no_text("e2e-made").await?;
    world.wait_text("e2e-env").await
}

pub async fn mcp_server_create_edit_and_delete(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let base = format!("/factories/{project}/settings/mcps");
    world.goto(&base).await?;
    world.settled().await?;
    world.wait_text("E2E MCP").await?;
    world
        .click("//a[starts-with(normalize-space(.),'New stdio')]")
        .await?;
    world.wait_path("/mcps/new").await?;
    world.fill(&labelled("MCP server ID"), "e2e-made").await?;
    world.fill(&labelled("Display name"), "E2E Made").await?;
    world.fill(&labelled("Command"), "echo made").await?;
    let mark = world.mark().await?;
    world.click(&submit("Create MCP server")).await?;
    world.wait_text("E2E Made").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/v1/mcp-servers").await? == 1,
        "saving must send one create request"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("E2E Made").await?;

    world.click(&labelled("Actions for e2e-made")).await?;
    world.click(&menu_item("Edit")).await?;
    world.wait_path("/e2e-made/edit").await?;
    world
        .fill(&labelled("Display name"), "E2E Renamed MCP")
        .await?;
    let mark = world.mark().await?;
    world.click(&submit("Save changes")).await?;
    world.wait_text("E2E Renamed MCP").await?;
    anyhow::ensure!(
        world.sent(mark, "PUT", "/api/v1/mcp-servers/").await? == 1,
        "saving must send one replace request"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("E2E Renamed MCP").await?;

    world.click(&labelled("Actions for e2e-made")).await?;
    world.click(&menu_item("Delete")).await?;
    world.wait_text("Delete MCP server").await?;
    world.click(&dialog_button("Delete")).await?;
    until("the MCP server to disappear", || async move {
        Ok((world
            .count("//*[normalize-space(.)='E2E Renamed MCP']")
            .await?
            == 0)
            .then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_no_text("E2E Renamed MCP").await?;
    world.wait_text("E2E MCP").await
}

pub async fn repository_settings_validate_and_persist(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let page = format!("/factories/{project}/settings/repositories");
    world.goto(&page).await?;
    world.settled().await?;
    world
        .fill("//*[@id='settings-workdir']", "relative/path")
        .await?;
    world
        .wait_text("Use an absolute path, such as /workspace.")
        .await?;
    anyhow::ensure!(
        world
            .count("//button[normalize-space(.)='Save working directory'][@disabled]")
            .await?
            == 1,
        "an invalid path must not be savable"
    );
    world
        .fill("//*[@id='settings-workdir']", "/workspace/e2e")
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Save working directory")).await?;
    until("the save request", || async move {
        Ok((world.sent(mark, "PATCH", "/environment").await? == 1).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    until("the saved directory", || async move {
        Ok((world.value("//*[@id='settings-workdir']").await? == "/workspace/e2e").then_some(()))
    })
    .await?;

    world
        .fill("//*[@id='settings-setup-command']", "make setup")
        .await?;
    world.click(&button("Save setup command")).await?;
    world.reload().await?;
    world.settled().await?;
    until("the saved command", || async move {
        Ok((world.value("//*[@id='settings-setup-command']").await? == "make setup").then_some(()))
    })
    .await?;
    world.fill("//*[@id='settings-setup-command']", "").await?;
    world.click(&button("Save setup command")).await?;
    world
        .wait_text("Clear the workspace setup command for this factory?")
        .await?;
    world.click(&button("Cancel")).await?;
    world.reload().await?;
    world.settled().await?;
    anyhow::ensure!(
        world.value("//*[@id='settings-setup-command']").await? == "make setup",
        "cancelling the confirmation must keep the command"
    );
    world.fill("//*[@id='settings-setup-command']", "").await?;
    world.click(&button("Save setup command")).await?;
    world
        .click(&button("Confirm clearing setup command"))
        .await?;
    world.reload().await?;
    world.settled().await?;
    until("the cleared command", || async move {
        Ok(world
            .value("//*[@id='settings-setup-command']")
            .await?
            .is_empty()
            .then_some(()))
    })
    .await
}

pub async fn theme_preference_survives_reload(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/settings/preferences"))
        .await?;
    world.settled().await?;
    world
        .click("//select[@id='settings-theme']/option[@value='dark']")
        .await?;
    world.reload().await?;
    world.settled().await?;
    until("the stored theme", || async move {
        Ok((world.value("//*[@id='settings-theme']").await? == "dark").then_some(()))
    })
    .await
}

fn wrapped(label: &str, tag: &str) -> String {
    format!("//label[starts-with(normalize-space(text()),'{label}')]/{tag}")
}

pub async fn settings_skill_create_edit_delete(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/settings/new-skill"))
        .await?;
    world.settled().await?;
    world.fill(&wrapped("Name", "input"), "Bad Name").await?;
    world.wait_text("lowercase").await.ok();
    anyhow::ensure!(
        world
            .count("//button[normalize-space(.)='Create skill'][@disabled]")
            .await?
            == 1,
        "an invalid name must not be creatable"
    );
    world
        .fill(&wrapped("Name", "input"), "e2e-settings-skill")
        .await?;
    world
        .fill(&wrapped("Description", "input"), "made in settings")
        .await?;
    world
        .fill(&wrapped("Instructions", "textarea"), "Answer briefly.")
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Create skill")).await?;
    world
        .wait_path("/settings/skills/e2e-settings-skill")
        .await
        .ok();
    until("the skill page", || async move {
        Ok(world
            .path()
            .await?
            .contains("e2e-settings-skill")
            .then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/skills").await? == 1,
        "creating must send one request"
    );
    world.settled().await?;
    until("the saved description", || async move {
        Ok(
            (world.value(&wrapped("Description", "input")).await? == "made in settings")
                .then_some(()),
        )
    })
    .await?;
    world
        .fill(&wrapped("Description", "input"), "edited in settings")
        .await?;
    world.click(&button("Save skill")).await?;
    until("the save request", || async move {
        Ok((world
            .sent(mark, "PUT", "/skills/e2e-settings-skill")
            .await?
            >= 1)
            .then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    until("the edited description", || async move {
        Ok(
            (world.value(&wrapped("Description", "input")).await? == "edited in settings")
                .then_some(()),
        )
    })
    .await?;
    world.click(&button("Delete skill")).await?;
    until("the skill to be gone", || async move {
        Ok(world
            .body_text()
            .await?
            .contains("No skill named")
            .then_some(())
            .or((!world.path().await?.contains("e2e-settings-skill")).then_some(())))
    })
    .await?;
    world
        .goto(&format!("/factories/{project}/settings/skills"))
        .await?;
    world.settled().await?;
    world.wait_no_text("e2e-settings-skill").await
}

pub async fn board_and_work_skill_routes_reach_the_settings_skill(
    world: &World,
) -> anyhow::Result<()> {
    let project = world.project;
    let document =
        "---\nname: e2e-routed-skill\ndescription: routed through boards\n---\nBe brief.\n";
    let (status, reply) = world
        .api(
            "POST",
            Some(project),
            &format!("/web/factory/projects/{project}/skills"),
            Some(&json!({"name": "e2e-routed-skill", "content": document})),
        )
        .await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "seed skill answered {status}: {reply}"
    );
    let base = format!("/factories/{project}");
    for (from, lands_in) in [
        (format!("{base}/work/skills"), "/settings/skills"),
        (format!("{base}/boards/e2e-flow/skills"), "/settings/skills"),
        (
            format!("{base}/work/skills/e2e-routed-skill"),
            "/settings/skills/e2e-routed-skill",
        ),
        (
            format!("{base}/boards/e2e-flow/skills/e2e-routed-skill"),
            "/settings/skills/e2e-routed-skill",
        ),
        (format!("{base}/work/new-skill"), "/settings/new-skill"),
        (
            format!("{base}/boards/e2e-flow/new-skill"),
            "/settings/new-skill",
        ),
    ] {
        world.goto(&from).await?;
        world.settled().await?;
        until(&format!("{from} to redirect"), || async {
            Ok(world.path().await?.ends_with(lands_in).then_some(()))
        })
        .await?;
    }
    world
        .goto(&format!("{base}/boards/e2e-flow/skills/e2e-routed-skill"))
        .await?;
    world.settled().await?;
    until("the routed skill's description", || async {
        Ok(
            (world.value(&wrapped("Description", "input")).await? == "routed through boards")
                .then_some(()),
        )
    })
    .await
}

pub async fn factory_details_save_and_cancel(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let page = format!("/factories/{project}/settings/factory-details");
    world.goto(&page).await?;
    world.settled().await?;
    world
        .fill("//*[@id='settings-factory-name']", "E2E Renamed Factory")
        .await?;
    world
        .fill(
            "//*[@id='settings-factory-description']",
            "Saved from settings",
        )
        .await?;
    world.click(&button("Cancel changes")).await?;
    anyhow::ensure!(
        world
            .value("//*[@id='settings-factory-description']")
            .await?
            != "Saved from settings",
        "cancelling must restore the saved description"
    );
    world
        .fill("//*[@id='settings-factory-name']", "E2E Renamed Factory")
        .await?;
    world
        .fill(
            "//*[@id='settings-factory-description']",
            "Saved from settings",
        )
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Save factory details")).await?;
    until("the patch request", || async move {
        Ok((world
            .sent(mark, "PATCH", &format!("/projects/{project}"))
            .await?
            == 1)
            .then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    until("the saved details", || async move {
        Ok(
            (world.value("//*[@id='settings-factory-name']").await? == "E2E Renamed Factory"
                && world
                    .value("//*[@id='settings-factory-description']")
                    .await?
                    == "Saved from settings")
                .then_some(()),
        )
    })
    .await
}

pub async fn memory_thresholds_save(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/settings/memory"))
        .await?;
    world.settled().await?;
    let observation = "//*[@id='memory-factory-observation-threshold']";
    let reflection = "//*[@id='memory-factory-reflection-threshold']";
    world.fill(observation, "2000").await?;
    world
        .wait_text("Enter a whole number of tokens above 2,000.")
        .await?;
    world.fill(observation, "41000").await?;
    world.fill(reflection, "91000").await?;
    let mark = world.mark().await?;
    world.click(&button("Save thresholds")).await?;
    until("the save request", || async move {
        Ok((world.sent(mark, "PUT", "/memory").await? >= 1).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    until("the saved thresholds", || async move {
        Ok((world.value(observation).await? == "41000"
            && world.value(reflection).await? == "91000")
            .then_some(()))
    })
    .await
}

pub async fn github_token_is_stored_and_removed(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/settings/connections"))
        .await?;
    world.settled().await?;
    world
        .wait_text("No reviewer GitHub token is stored.")
        .await?;
    world
        .click("//select[@id='github-pat-kind']/option[@value='reviewer']")
        .await?;
    world
        .fill("//*[@id='github-pat-token']", "has a space")
        .await?;
    world
        .wait_text("Remove spaces and other whitespace inside the token.")
        .await?;
    world
        .fill("//*[@id='github-pat-token']", "ghp_e2e_fake_reviewer_token")
        .await?;
    let mark = world.mark().await?;
    world.click("//button[@data-pat-save='true']").await?;
    world
        .wait_text("A reviewer GitHub token is stored.")
        .await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/web/github/pat").await? == 1,
        "saving must send one request"
    );
    world.reload().await?;
    world.settled().await?;
    world
        .wait_text("A reviewer GitHub token is stored.")
        .await?;
    anyhow::ensure!(
        !world
            .body_text()
            .await?
            .contains("ghp_e2e_fake_reviewer_token"),
        "the stored token must never be shown again"
    );
    world.click(&button("Remove reviewer token")).await?;
    world.click(&button("Cancel")).await?;
    world
        .wait_text("A reviewer GitHub token is stored.")
        .await?;
    world.click(&button("Remove reviewer token")).await?;
    world.click(&button("Confirm removal")).await?;
    world
        .wait_text("No reviewer GitHub token is stored.")
        .await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("No reviewer GitHub token is stored.").await
}

pub async fn model_scope_is_saved(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/settings/models"))
        .await?;
    world.settled().await?;
    world
        .click("//select[@id='settings-model-scope']/option[@value='hybrid']")
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Save model scope")).await?;
    until("the save request", || async move {
        Ok((world
            .sent(mark, "PATCH", &format!("/projects/{project}"))
            .await?
            == 1)
            .then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    until("the saved scope", || async move {
        Ok((world.value("//*[@id='settings-model-scope']").await? == "hybrid").then_some(()))
    })
    .await
}
