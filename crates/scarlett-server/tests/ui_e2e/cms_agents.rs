use serde_json::{json, Value};

use crate::kit::{button, until, World};

const BLOCK: &str = "//textarea[@aria-label='Block 1 content']";

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

fn link(name: &str) -> String {
    format!("//a[normalize-space(.)={}]", crate::kit::xlit(name))
}

async fn get(world: &World, project: uuid::Uuid, path: &str) -> anyhow::Result<Value> {
    let (status, body) = world.api("GET", Some(project), path, None).await?;
    anyhow::ensure!(status == 200, "GET {path} answered {status}: {body}");
    Ok(body)
}

async fn versions(world: &World, project: uuid::Uuid, agent: &str) -> anyhow::Result<Vec<Value>> {
    let body = get(
        world,
        project,
        &format!("/api/stored/agents/{agent}/versions?page=0&perPage=50&orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=DESC"),
    )
    .await?;
    Ok(body["versions"].as_array().cloned().unwrap_or_default())
}

fn instruction_text(body: &Value) -> String {
    match &body["instructions"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| {
                block["content"]
                    .as_str()
                    .or_else(|| block["content"]["text"].as_str())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

async fn seed_agent(
    world: &World,
    project: uuid::Uuid,
    id: &str,
    name: &str,
    instructions: &str,
    auto_publish: bool,
) -> anyhow::Result<Value> {
    let (status, body) = world
        .api(
            "POST",
            Some(project),
            "/api/stored/agents",
            Some(&json!({
                "id": id,
                "name": name,
                "description": "Seeded for the CMS editor",
                "instructions": instructions,
                "model": {"provider": "openai", "name": "scripted"},
                "autoPublish": auto_publish
            })),
        )
        .await?;
    anyhow::ensure!(status == 200, "seed agent answered {status}: {body}");
    Ok(body)
}

async fn open_section(world: &World, name: &str, path: &str) -> anyhow::Result<()> {
    world
        .click(&format!(
            "//nav[@aria-label='Agent sections']//a[.//strong[normalize-space(.)={}]]",
            crate::kit::xlit(name)
        ))
        .await?;
    world.wait_path(path).await?;
    world
        .find(&format!(
            "//fieldset[@aria-label={}]",
            crate::kit::xlit(name)
        ))
        .await?;
    Ok(())
}

async fn open_create(world: &World) -> anyhow::Result<()> {
    world
        .goto(&format!("/cms/agents/create?project={}", world.empty))
        .await?;
    world.settled().await?;
    world.find(&by_id("agent-name")).await?;
    until("the model providers to load", || async {
        Ok((world
            .count("//select[@id='agent-provider']/option[@value='openai']")
            .await?
            == 1)
            .then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.count(BLOCK).await? == 1,
        "Identity must render the initial empty Instructions block"
    );
    anyhow::ensure!(
        world.value(BLOCK).await? == "",
        "a new agent must start with empty instructions"
    );
    Ok(())
}

async fn fill_required(world: &World, name: &str) -> anyhow::Result<()> {
    world.fill(&by_id("agent-name"), name).await?;
    world
        .fill(
            &by_id("agent-description"),
            "Created through the CMS editor",
        )
        .await?;
    world
        .click("//select[@id='agent-provider']/option[@value='openai']")
        .await?;
    until("the provider selection to apply", || async {
        Ok((world.value(&by_id("agent-provider")).await? == "openai").then_some(()))
    })
    .await?;
    world.fill(&by_id("agent-model"), "scripted").await?;
    Ok(())
}

pub async fn create_validates_and_opens_the_saved_agent(world: &World) -> anyhow::Result<()> {
    open_create(world).await?;
    let mark = world.mark().await?;
    world.click(&button("Create agent")).await?;
    world
        .wait_text("Please fill in all required fields: Name is required")
        .await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/stored/agents").await? == 0,
        "an invalid draft must not be posted"
    );
    world
        .find("//*[@id='agent-name' and @aria-invalid='true']")
        .await?;

    fill_required(world, "CMS created agent").await?;
    world.click(&button("Next: Instructions")).await?;
    world.wait_path("/instruction-blocks").await?;
    world.fill(BLOCK, "Initial CMS instructions").await?;
    world.click(&button("Next: Tools")).await?;
    world.wait_path("/tools").await?;
    world.find("//fieldset[@aria-label='Tools']").await?;

    let mark = world.mark().await?;
    world.click(&button("Create agent")).await?;
    world.wait_text("Agent created successfully").await?;
    until("the created agent to open", || async {
        let path = world.path().await?;
        Ok((path.contains("/cms/agents/") && path.contains("/edit")).then_some(()))
    })
    .await?;
    let path = world.path().await?;
    let agent = path
        .split("/cms/agents/")
        .nth(1)
        .and_then(|tail| tail.split("/edit").next())
        .unwrap_or_default();
    anyhow::ensure!(
        !agent.is_empty(),
        "create did not navigate to an agent: {path}"
    );
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/stored/agents").await? == 1,
        "create must post exactly one agent"
    );
    let draft = get(
        world,
        world.empty,
        &format!("/api/stored/agents/{agent}?status=draft"),
    )
    .await?;
    anyhow::ensure!(draft["name"] == "CMS created agent", "{draft}");
    anyhow::ensure!(
        instruction_text(&draft) == "Initial CMS instructions",
        "created instructions differ: {draft}"
    );
    anyhow::ensure!(draft["model"]["name"] == "scripted", "{draft}");
    anyhow::ensure!(draft["status"] == "draft", "{draft}");
    anyhow::ensure!(draft["resolvedVersionId"].is_string(), "{draft}");
    anyhow::ensure!(draft["activeVersionId"].is_null(), "{draft}");
    let published = get(world, world.empty, &format!("/api/stored/agents/{agent}")).await?;
    anyhow::ensure!(published["activeVersionId"].is_null(), "{published}");
    world.wait_text("Unpublished changes").await?;
    world.wait_text("CMS created agent").await?;
    world
        .find("//aside[@aria-labelledby='version-history']")
        .await?;

    world.reload().await?;
    world.settled().await?;
    anyhow::ensure!(
        world.value(&by_id("agent-name")).await? == "CMS created agent",
        "the created agent must survive a reload"
    );
    open_section(world, "Instructions", "/instruction-blocks").await?;
    anyhow::ensure!(
        world.value(BLOCK).await? == "Initial CMS instructions",
        "the created instructions must survive a reload"
    );
    Ok(())
}

pub async fn edit_save_publish_and_restore_versions(world: &World) -> anyhow::Result<()> {
    let created = seed_agent(
        world,
        world.empty,
        "cms-version-agent",
        "CMS version agent",
        "Version one instructions",
        true,
    )
    .await?;
    let first = created["activeVersionId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    anyhow::ensure!(!first.is_empty(), "seed did not publish v1: {created}");
    let page = format!("/cms/agents/cms-version-agent/edit?project={}", world.empty);
    world.goto(&page).await?;
    world.settled().await?;
    world.find(&by_id("agent-name")).await?;
    open_section(world, "Instructions", "/instruction-blocks").await?;
    anyhow::ensure!(
        world.value(BLOCK).await? == "Version one instructions",
        "the editor must load the stored draft"
    );
    world
        .find("//aside[@aria-labelledby='version-history']//*[contains(.,'Published')]")
        .await?;

    world.fill(BLOCK, "Version two instructions").await?;
    world.wait_text("Unsaved changes").await?;
    world
        .fill(
            "//input[@aria-label='Change message (optional)']",
            "Second CMS draft",
        )
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Save")).await?;
    world.wait_text("Draft saved").await?;
    anyhow::ensure!(
        world
            .sent(mark, "PATCH", "/api/stored/agents/cms-version-agent")
            .await?
            == 1,
        "save must patch exactly once"
    );
    let draft = get(
        world,
        world.empty,
        "/api/stored/agents/cms-version-agent?status=draft",
    )
    .await?;
    let second = draft["resolvedVersionId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    anyhow::ensure!(!second.is_empty() && second != first, "{draft}");
    anyhow::ensure!(
        instruction_text(&draft) == "Version two instructions",
        "{draft}"
    );
    let published = get(world, world.empty, "/api/stored/agents/cms-version-agent").await?;
    anyhow::ensure!(
        published["activeVersionId"] == first,
        "saving must not publish: {published}"
    );
    anyhow::ensure!(
        instruction_text(&published) == "Version one instructions",
        "saving changed the active instructions: {published}"
    );
    world
        .find("//aside[@aria-labelledby='version-history']//*[contains(.,'Second CMS draft')]")
        .await?;
    world.wait_text("Unpublished changes").await?;

    let mark = world.mark().await?;
    world
        .click(&format!("{}[not(@disabled)]", button("Publish")))
        .await?;
    world.wait_text("Agent published").await?;
    anyhow::ensure!(
        world
            .sent(
                mark,
                "POST",
                &format!("/api/stored/agents/cms-version-agent/versions/{second}/activate")
            )
            .await?
            == 1,
        "publish must activate the latest draft"
    );
    let published = get(world, world.empty, "/api/stored/agents/cms-version-agent").await?;
    anyhow::ensure!(published["activeVersionId"] == second, "{published}");
    anyhow::ensure!(
        instruction_text(&published) == "Version two instructions",
        "{published}"
    );
    world.wait_no_text("Unpublished changes").await?;

    world
        .click(&format!(
            "//aside[@aria-labelledby='version-history']//a[.//strong[normalize-space(.)=\"v1\"]]"
        ))
        .await?;
    world.wait_path(&format!("versionId={first}")).await?;
    world.wait_text("This is a previous version").await?;
    until("the previous version to load", || async {
        let loaded = world.value(BLOCK).await? == "Version one instructions";
        let disabled = world
            .count("//fieldset[@disabled and @aria-label='Instructions']")
            .await?
            == 1;
        Ok((loaded && disabled).then_some(()))
    })
    .await?;
    world.find(&button("Restore this version")).await?;
    world.find(&button("Publish this version")).await?;

    world
        .click(&format!(
            "{}[not(@disabled)]",
            button("Restore this version")
        ))
        .await?;
    world.wait_text("Restore this version?").await?;
    world.click(&button("Restore version")).await?;
    world.wait_text("Version restored as a new draft").await?;
    world.wait_no_text("This is a previous version").await?;
    let restored = get(
        world,
        world.empty,
        "/api/stored/agents/cms-version-agent?status=draft",
    )
    .await?;
    anyhow::ensure!(
        instruction_text(&restored) == "Version one instructions",
        "restore did not become the newest draft: {restored}"
    );
    let restored_id = restored["resolvedVersionId"].as_str().unwrap_or_default();
    anyhow::ensure!(
        restored_id != first && restored_id != second,
        "restore must create a new version: {restored}"
    );
    let published = get(world, world.empty, "/api/stored/agents/cms-version-agent").await?;
    anyhow::ensure!(
        published["activeVersionId"] == second,
        "restore must not change the active version: {published}"
    );
    let history = versions(world, world.empty, "cms-version-agent").await?;
    anyhow::ensure!(
        history.iter().any(|version| version["id"] == restored_id),
        "restored version missing from history: {history:?}"
    );
    until("the restored draft to be shown", || async {
        let path = world.path().await?;
        let restored = world.value(BLOCK).await? == "Version one instructions";
        Ok((restored && !path.contains("versionId=")).then_some(()))
    })
    .await?;
    Ok(())
}

pub async fn edit_load_failure_and_missing_agent_are_distinct(world: &World) -> anyhow::Result<()> {
    seed_agent(
        world,
        world.empty,
        "cms-retry-agent",
        "CMS retry agent",
        "Retry instructions",
        true,
    )
    .await?;
    let page = format!("/cms/agents/cms-retry-agent/edit?project={}", world.empty);
    world
        .fail("/api/stored/agents/cms-retry-agent?status=draft", 500)
        .await?;
    world.goto(&page).await?;
    world.settled().await?;
    world.wait_text("Couldn't load this agent").await?;
    world.find(&button("Try again")).await?;
    world.heal().await?;
    world.click(&button("Try again")).await?;
    until("the retried agent to load", || async {
        Ok((world.value(&by_id("agent-name")).await? == "CMS retry agent").then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.value(&by_id("agent-name")).await? == "CMS retry agent",
        "retry must load the agent"
    );

    world
        .goto(&format!(
            "/cms/agents/missing-cms-agent/edit?project={}",
            world.empty
        ))
        .await?;
    world.settled().await?;
    world.wait_text("Agent not found").await?;
    world
        .wait_text("This agent does not exist in the selected project.")
        .await?;
    world.find(&link("Create an agent")).await?;
    world.heal().await?;
    Ok(())
}

pub async fn create_without_a_project_offers_a_choice(world: &World) -> anyhow::Result<()> {
    world.goto("/cms/agents/create").await?;
    world.settled().await?;
    world.wait_text("Select a project").await?;
    world
        .wait_text("Agents belong to a project. Choose one to create or edit its agents.")
        .await?;
    world.find(&link("Choose a project")).await?;
    anyhow::ensure!(
        world.count(&by_id("agent-name")).await? == 0,
        "the editor must not render without a project"
    );
    Ok(())
}
