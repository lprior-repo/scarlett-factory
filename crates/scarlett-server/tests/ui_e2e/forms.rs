use crate::kit::{button, testid, until, World};

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

pub async fn onboarding_creates_a_factory(world: &World) -> anyhow::Result<()> {
    world.goto("/onboarding").await?;
    world.settled().await?;
    world.find(&testid("onboarding")).await?;
    world.wait_text("Step 1 of 2").await?;
    anyhow::ensure!(
        world.count(&button("Cancel")).await? == 0,
        "/onboarding has no cancel: there is no factory to return to"
    );
    world.fill(&by_id("factory-name"), "   ").await?;
    world.click(&button("Continue")).await?;
    world.wait_text("Enter a factory name.").await?;
    world
        .fill(&by_id("factory-name"), "E2E Onboarding Factory")
        .await?;
    world.click(&button("Continue")).await?;
    world
        .wait_text("Factory name: E2E Onboarding Factory")
        .await?;
    world.wait_text("Step 2 of 2").await?;
    world.click(&button("Back")).await?;
    world.find(&by_id("factory-name")).await?;
    world.wait_text("Step 1 of 2").await?;
    world.click(&button("Continue")).await?;
    world
        .wait_text("Factory name: E2E Onboarding Factory")
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Create factory")).await?;
    until("the new factory to open", || async move {
        Ok((world.sent(mark, "POST", "/projects").await? == 1).then_some(()))
    })
    .await?;
    until("the factory home to open", || async move {
        let path = world.path().await?;
        Ok((path.starts_with("/factories/")).then_some(()))
    })
    .await?;
    world.wait_text("E2E Onboarding Factory").await
}

pub async fn global_settings_lists_each_factory(world: &World) -> anyhow::Result<()> {
    let (alpha, beta) = (world.project, world.other);
    world.goto("/settings/general").await?;
    world.settled().await?;
    world.find(&testid("factory-picker")).await?;
    world.wait_text("Choose a factory").await?;
    for (id, name) in [(alpha, "E2E Alpha"), (beta, "E2E Beta")] {
        let link = format!("//main[@data-testid='factory-picker']//a[contains(@href,'{id}')]");
        world.find(&link).await?;
        world.wait_text(name).await?;
    }
    world
        .click(&format!(
            "//main[@data-testid='factory-picker']//a[contains(@href,'{beta}')]"
        ))
        .await?;
    until("the beta settings to open", || async move {
        Ok((world.path().await? == format!("/factories/{beta}/settings/general")).then_some(()))
    })
    .await?;
    world.settled().await?;
    Ok(())
}

pub async fn new_factory_wizard_creates_a_project(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/new-factory"))
        .await?;
    world.settled().await?;
    world.fill(&by_id("factory-name"), "   ").await?;
    world.click(&button("Continue")).await?;
    world
        .fill(&by_id("factory-name"), "E2E Wizard Factory")
        .await?;
    world.click(&button("Continue")).await?;
    world.wait_text("Factory name: E2E Wizard Factory").await?;
    world.click(&button("Back")).await?;
    world.find(&by_id("factory-name")).await?;
    world.click(&button("Continue")).await?;
    let mark = world.mark().await?;
    world.click(&button("Create factory")).await?;
    until("the new factory to open", || async {
        let path = world.path().await?;
        Ok((path.starts_with("/factories/") && !path.contains(&project.to_string())).then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/projects").await? == 1,
        "creating must send one request"
    );
    world.wait_text("E2E Wizard Factory").await
}

pub async fn new_factory_wizard_cancel_returns_home(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/new-factory"))
        .await?;
    world.settled().await?;
    world.click(&button("Cancel")).await?;
    until("the factory home", || async {
        Ok((world.path().await? == format!("/factories/{project}")).then_some(()))
    })
    .await
}

pub async fn builder_agent_starter_creates_an_agent(world: &World) -> anyhow::Result<()> {
    world
        .goto(&format!(
            "/agent-builder/agents/create?project={}",
            world.project
        ))
        .await?;
    world.settled().await?;
    let submit = "//*[@data-testid='agent-builder-starter-submit']";
    until("the starter to be ready", || async {
        Ok(world
            .count(&format!("{submit}[@disabled]"))
            .await?
            .eq(&1)
            .then_some(()))
    })
    .await?;
    world
        .fill(
            &by_id("agent-starter-input"),
            "An agent that triages bug reports",
        )
        .await?;
    let mark = world.mark().await?;
    world.click(submit).await?;
    until("the editor to open", || async {
        Ok(world.path().await?.ends_with("/edit").then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/").await? >= 1,
        "starting must reach the server"
    );
    world.reload().await?;
    world.settled().await?;
    anyhow::ensure!(
        world.path().await?.contains("/agent-builder/agents/"),
        "reload left the editor"
    );
    world
        .goto(&format!("/agent-builder/agents?project={}", world.project))
        .await?;
    world.settled().await?;
    world.wait_text("triages bug reports").await
}

async fn create_builder_agent(
    world: &World,
    id: &str,
    name: &str,
    description: &str,
    visibility: &str,
) -> anyhow::Result<()> {
    let (status, reply) = world
        .api(
            "POST",
            Some(world.project),
            "/api/stored/agents",
            Some(&serde_json::json!({
                "id": id,
                "name": name,
                "description": description,
                "instructions": "Answer briefly.",
                "visibility": visibility,
                "model": {"provider": "openai", "name": "scripted"},
                "autoPublish": true
            })),
        )
        .await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "seed agent answered {status}: {reply}"
    );
    Ok(())
}

pub async fn builder_root_redirects_for_empty_and_populated_projects(
    world: &World,
) -> anyhow::Result<()> {
    world
        .goto(&format!("/agent-builder?project={}", world.empty))
        .await?;
    world.wait_path("/agent-builder/agents/create").await?;
    world.wait_text("What should we build today?").await?;

    let (status, reply) = world
        .api(
            "POST",
            Some(world.empty),
            "/api/stored/agents",
            Some(&serde_json::json!({
                "id": "e2e-root-agent",
                "name": "E2E Root Agent",
                "description": "root redirect fixture",
                "instructions": "Answer briefly.",
                "visibility": "private",
                "model": {"provider": "openai", "name": "scripted"},
                "autoPublish": true
            })),
        )
        .await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "seed empty-project agent answered {status}: {reply}"
    );
    world
        .goto(&format!("/agent-builder?project={}", world.empty))
        .await?;
    world.wait_path("/agent-builder/agents").await?;
    world.wait_text("E2E Root Agent").await
}

pub async fn builder_agents_search_star_and_open(world: &World) -> anyhow::Result<()> {
    create_builder_agent(
        world,
        "e2e-list-alpha",
        "Alpha Triage",
        "classifies incoming requests",
        "private",
    )
    .await?;
    create_builder_agent(
        world,
        "e2e-list-beta",
        "Beta Writer",
        "drafts release notes",
        "private",
    )
    .await?;
    world
        .goto(&format!("/agent-builder/agents?project={}", world.project))
        .await?;
    world.settled().await?;
    world.wait_text("Alpha Triage").await?;
    world.wait_text("Beta Writer").await?;

    world.fill(&by_id("agent-search"), "release").await?;
    world.wait_text("Beta Writer").await?;
    world.wait_no_text("Alpha Triage").await?;
    world
        .fill(&by_id("agent-search"), "no such builder agent")
        .await?;
    world.wait_text("No agents match your search").await?;
    world.fill(&by_id("agent-search"), "").await?;
    world.wait_text("Alpha Triage").await?;

    let alpha = "//li[.//a[contains(@href,'/agent-builder/agents/e2e-list-alpha/view')]]";
    let beta = "//li[.//a[contains(@href,'/agent-builder/agents/e2e-list-beta/view')]]";
    let mark = world.mark().await?;
    world
        .click(&format!("{alpha}//button[@aria-label='Star agent']"))
        .await?;
    until("the favorite mutation and refreshed list", || async {
        Ok((world.sent(mark, "PUT", "/favorite").await? == 1
            && world
                .count(&format!("{alpha}//button[@aria-label='Unstar agent']"))
                .await?
                == 1
            && world
                .count(&format!("{beta}//button[@aria-label='Star agent']"))
                .await?
                == 1)
            .then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    world
        .find(&format!("{alpha}//button[@aria-label='Unstar agent']"))
        .await?;
    world
        .find(&format!("{beta}//button[@aria-label='Star agent']"))
        .await?;

    world.click("//a[normalize-space(.)='New agent']").await?;
    world.wait_path("/agent-builder/agents/create").await?;
    world.wait_text("What should we build today?").await?;
    world
        .goto(&format!("/agent-builder/agents?project={}", world.project))
        .await?;
    world.settled().await?;
    world.wait_text("Alpha Triage").await?;
    world
        .click("//ul[@aria-label='Agents']//a[contains(@href,'/agent-builder/agents/e2e-list-alpha/view')]")
        .await?;
    world
        .wait_path("/agent-builder/agents/e2e-list-alpha/view")
        .await?;
    world.wait_text("Alpha Triage").await
}

pub async fn builder_collections_tabs_search_star_and_open(world: &World) -> anyhow::Result<()> {
    create_builder_agent(
        world,
        "e2e-collection-alpha",
        "Collection Alpha",
        "finds collection fixtures",
        "public",
    )
    .await?;
    create_builder_agent(
        world,
        "e2e-collection-private",
        "Collection Private",
        "must stay out of the public library",
        "private",
    )
    .await?;
    world
        .goto(&format!("/agent-builder/library?project={}", world.project))
        .await?;
    world.settled().await?;
    world.find(&testid("library-collection")).await?;
    world.wait_text("Collection Alpha").await?;
    world.wait_no_text("Collection Private").await?;

    world.fill(&by_id("collection-search"), "fixtures").await?;
    world.wait_text("Collection Alpha").await?;
    world
        .fill(&by_id("collection-search"), "missing collection")
        .await?;
    world.wait_text("No agents match your search").await?;
    world.fill(&by_id("collection-search"), "").await?;
    world.wait_text("Collection Alpha").await?;

    let mark = world.mark().await?;
    let alpha = "//li[.//a[contains(@class,'collection-row-link') and contains(@href,'e2e-collection-alpha')]]";
    world
        .click(&format!("{alpha}//button[@aria-label='Star agent']"))
        .await?;
    until("the library star to persist", || async {
        Ok((world.sent(mark, "PUT", "/favorite").await? == 1
            && world
                .count(&format!("{alpha}//button[@aria-label='Unstar agent']"))
                .await?
                == 1)
            .then_some(()))
    })
    .await?;

    world.click(&by_id("collection-tab-skills")).await?;
    until("the skills tab to be selected", || async {
        Ok((world
            .attribute(&by_id("collection-tab-skills"), "aria-selected")
            .await?
            .as_deref()
            == Some("true"))
        .then_some(()))
    })
    .await?;
    world.wait_text("E2E Skill").await?;
    world
        .fill(&by_id("collection-search"), "not a seeded skill")
        .await?;
    world.wait_text("No skills match your search").await?;
    world.fill(&by_id("collection-search"), "").await?;
    world.wait_text("E2E Skill").await?;
    world.click(&by_id("collection-tab-agents")).await?;
    world.wait_text("Collection Alpha").await?;

    world
        .goto(&format!(
            "/agent-builder/favorite?project={}",
            world.project
        ))
        .await?;
    world.settled().await?;
    world.find(&testid("favorite-collection")).await?;
    world.wait_text("Collection Alpha").await?;
    let mark = world.mark().await?;
    world.click(&button("Unstar agent")).await?;
    until("the favorite to be removed", || async {
        Ok((world.sent(mark, "DELETE", "/favorite").await? == 1).then_some(()))
    })
    .await?;
    world.wait_text("No favorite agents yet").await?;

    world
        .goto(&format!("/agent-builder/library?project={}", world.project))
        .await?;
    world.settled().await?;
    world.wait_text("Collection Alpha").await?;
    world
        .click("//a[contains(@class,'collection-row-link') and contains(@href,'/agent-builder/agents/e2e-collection-alpha/view')]")
        .await?;
    world
        .wait_path("/agent-builder/agents/e2e-collection-alpha/view")
        .await?;
    world.wait_text("Collection Alpha").await
}

pub async fn builder_create_agent_examples_and_back(world: &World) -> anyhow::Result<()> {
    world
        .goto(&format!(
            "/agent-builder/agents/create?project={}",
            world.project
        ))
        .await?;
    world.settled().await?;
    world.click(&button("Support triage")).await?;
    until("the first example to fill the prompt", || async {
        Ok(world
            .value(&by_id("agent-starter-input"))
            .await?
            .starts_with("Build an agent that triages incoming customer support emails.")
            .then_some(()))
    })
    .await?;
    world.click(&button("Standup bot")).await?;
    until("the second example to replace the prompt", || async {
        Ok(world
            .value(&by_id("agent-starter-input"))
            .await?
            .starts_with("Build an agent that runs an async Slack standup.")
            .then_some(()))
    })
    .await?;
    world.click(&testid("agent-builder-back-to-list")).await?;
    world.wait_path("/agent-builder/agents").await?;
    world.wait_text("My agents").await
}

pub async fn signed_in_user_is_sent_on_from_signin(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/signin?returnTo=%2Ffactories%2F{project}%2Fhome"))
        .await?;
    until("the return address", || async {
        Ok(world
            .path()
            .await?
            .eq(&format!("/factories/{project}/home"))
            .then_some(()))
    })
    .await?;
    world.find("//main[@class='factory-home']/h1").await?;
    Ok(())
}

pub async fn builder_agent_full_edit_persists_and_deletes(world: &World) -> anyhow::Result<()> {
    let agent = "e2e-builder-agent";
    let (status, reply) = world
        .api(
            "POST",
            Some(world.project),
            "/api/stored/agents",
            Some(&serde_json::json!({
                "id": agent,
                "name": "E2E Agent",
                "instructions": "Answer briefly.",
                "model": {"provider": "openai", "name": "scripted"},
                "autoPublish": true
            })),
        )
        .await?;
    anyhow::ensure!(
        status == 200 || status == 201,
        "seed agent answered {status}: {reply}"
    );
    world
        .goto(&format!(
            "/agent-builder/agents/{agent}/edit?project={}",
            world.project
        ))
        .await?;
    world.settled().await?;
    until("the profile to load", || async {
        Ok((world.value(&by_id("agent-name")).await? == "E2E Agent").then_some(()))
    })
    .await?;
    world.fill(&by_id("agent-name"), "E2E Edited Agent").await?;
    world
        .fill(&by_id("agent-description"), "Edited through the builder")
        .await?;
    world
        .fill(&by_id("agent-instructions"), "Always reply in one word.")
        .await?;
    until("the autosave", || async {
        Ok((world
            .count("//*[@data-testid='agent-builder-autosave-saved']")
            .await?
            == 1)
            .then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    until("the saved profile", || async {
        Ok(
            (world.value(&by_id("agent-name")).await? == "E2E Edited Agent"
                && world.value(&by_id("agent-description")).await? == "Edited through the builder"
                && world.value(&by_id("agent-instructions")).await? == "Always reply in one word.")
                .then_some(()),
        )
    })
    .await?;
    world
        .goto(&format!(
            "/agent-builder/agents/{agent}/view?project={}",
            world.project
        ))
        .await?;
    world.settled().await?;
    world.wait_text("E2E Edited Agent").await?;
    world
        .goto(&format!(
            "/agent-builder/agents/{agent}/edit?project={}",
            world.project
        ))
        .await?;
    world.settled().await?;
    world
        .click("//*[@data-testid='agent-builder-delete-agent']")
        .await?;
    world.click(&button("Cancel")).await?;
    world
        .click("//*[@data-testid='agent-builder-delete-agent']")
        .await?;
    world
        .click("//*[@data-testid='agent-builder-delete-agent-confirm']")
        .await?;
    until("the agents list", || async {
        Ok(world
            .path()
            .await?
            .ends_with("/agent-builder/agents")
            .then_some(()))
    })
    .await?;
    world.wait_no_text("E2E Edited Agent").await
}
