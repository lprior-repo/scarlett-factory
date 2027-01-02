use serde_json::{Value, json};

use crate::kit::{World, testid, until};

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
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

async fn create_prompt(world: &World, name: &str, description: &str) -> anyhow::Result<String> {
    let created = ok(
        world,
        "POST",
        "/api/stored/prompt-blocks",
        Some(json!({
            "name": name,
            "description": description,
            "content": format!("Content for {name}")
        })),
    )
    .await?;
    created["id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("prompt has no id: {created}"))
}

fn prompt_row(name: &str) -> String {
    format!("//tr[@data-testid='prompt-row'][.//a[normalize-space(.)='{name}']]")
}

async fn pick_version(world: &World, version: &str) -> anyhow::Result<()> {
    world
        .click(&format!(
            "//select[@data-testid='prompt-version']/option[@value='{version}']"
        ))
        .await?;
    world.wait_path(&format!("versionId={version}")).await
}

async fn at_latest(world: &World, edit: &str) -> anyhow::Result<()> {
    until("the latest version address", || async {
        let path = world.path().await?;
        Ok((path == edit).then_some(()))
    })
    .await
}

pub async fn list_searches_and_opens(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    create_prompt(world, "Prompt Alpha", "calm introduction").await?;
    create_prompt(world, "Prompt Beta", "technical reference").await?;
    let list = format!("/factories/{project}/prompts");
    world.goto(&list).await?;
    world.settled().await?;
    world.find(&testid("prompts-page")).await?;
    world.find(&prompt_row("Prompt Alpha")).await?;
    world.find(&prompt_row("Prompt Beta")).await?;

    world.fill(&by_id("prompt-search"), "technical").await?;
    world.wait_no_text("Prompt Alpha").await?;
    world.find(&prompt_row("Prompt Beta")).await?;
    world
        .click("//button[contains(@class,'prompt-search-icon')]")
        .await?;
    anyhow::ensure!(
        world
            .ui
            .evaluate("document.activeElement && document.activeElement.id")
            .await?
            .as_deref()
            == Some("prompt-search"),
        "the search icon must focus the search field"
    );
    world
        .fill(&by_id("prompt-search"), "no matching prompt")
        .await?;
    world.wait_text("No Prompts match your search").await?;
    world.fill(&by_id("prompt-search"), "").await?;
    world.find(&prompt_row("Prompt Alpha")).await?;

    world
        .click(&prompt_row("Prompt Alpha").to_owned() + "//a")
        .await?;
    world.wait_path("/cms/prompts/").await?;
    world.wait_path("/edit").await?;
    world.find(&testid("prompt-edit-page")).await?;
    anyhow::ensure!(
        world.value(&by_id("prompt-content")).await? == "Content for Prompt Alpha",
        "the opened prompt must contain its stored content"
    );
    Ok(())
}

pub async fn create_validates_variables_and_opens_the_prompt(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/cms/prompts/create"))
        .await?;
    world.settled().await?;
    world.find(&testid("prompt-create-page")).await?;
    world.click(&testid("prompt-create")).await?;
    world
        .wait_text("Please fill in all required fields")
        .await?;
    world.wait_text("Name is required").await?;
    world.wait_text("Content is required").await?;
    anyhow::ensure!(
        call(world, "GET", "/api/stored/prompt-blocks", None)
            .await?
            .1["promptBlocks"]
            .as_array()
            .is_some_and(|blocks| {
                !blocks
                    .iter()
                    .any(|block| block["name"] == "Browser variable prompt")
            }),
        "an invalid create must not store a prompt"
    );

    world
        .fill(&by_id("prompt-name"), "Browser variable prompt")
        .await?;
    world
        .fill(&by_id("prompt-description"), "created with a variable")
        .await?;
    world
        .fill(&by_id("prompt-content"), "Welcome {{reader}}")
        .await?;
    world.click(&by_id("prompt-add-variable")).await?;
    world.fill(&by_id("prompt-variable-0"), "reader").await?;
    let mark = world.mark().await?;
    world.click(&testid("prompt-create")).await?;
    until("the created prompt to open", || async {
        Ok(world.path().await?.ends_with("/edit").then_some(()))
    })
    .await?;
    world.find(&testid("prompt-edit-page")).await?;
    anyhow::ensure!(
        world
            .sent(mark, "POST", "/api/stored/prompt-blocks")
            .await?
            == 1,
        "Create prompt block must send one request"
    );
    let path = world.path().await?;
    let id = path
        .split("/prompts/")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .ok_or_else(|| anyhow::anyhow!("no prompt id in {path}"))?;
    until("the variable schema to be stored", || async {
        let block = ok(
            world,
            "GET",
            &format!("/api/stored/prompt-blocks/{id}?status=draft"),
            None,
        )
        .await?;
        Ok(
            (block["requestContextSchema"]["properties"]["reader"]["type"] == "string")
                .then_some(()),
        )
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    world.find(&by_id("prompt-variable-0")).await?;
    anyhow::ensure!(
        world.value(&by_id("prompt-variable-0")).await? == "reader",
        "the created variable must survive reload"
    );
    Ok(())
}

pub async fn versions_publish_and_restore_an_older_version(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let id = create_prompt(world, "Versioned browser prompt", "first").await?;
    let parent = format!("/api/stored/prompt-blocks/{id}");
    let initial = ok(world, "GET", &format!("{parent}?status=draft"), None).await?;
    let first = initial["resolvedVersionId"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("initial version is missing: {initial}"))?
        .to_owned();

    let edit = format!("/factories/{project}/cms/prompts/{id}/edit");
    world.goto(&edit).await?;
    world.settled().await?;
    world
        .fill(&by_id("prompt-content"), "Published browser content")
        .await?;
    world
        .click(&format!("{}[not(@disabled)]", testid("prompt-publish")))
        .await?;
    world
        .wait_path(&format!("/factories/{project}/prompts"))
        .await?;
    world.find(&prompt_row("Versioned browser prompt")).await?;
    let published = ok(world, "GET", &parent, None).await?;
    anyhow::ensure!(
        published["content"] == "Published browser content",
        "Publish must activate the edited content: {published}"
    );
    let second = published["activeVersionId"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("published version is missing: {published}"))?
        .to_owned();
    anyhow::ensure!(first != second, "Publish must create a new version");

    world.goto(&edit).await?;
    world.settled().await?;
    world.find(&testid("prompt-version")).await?;
    pick_version(world, &first).await?;
    world.settled().await?;
    world.find(&testid("prompt-previous-version")).await?;
    anyhow::ensure!(
        world.value(&by_id("prompt-content")).await? == "Content for Versioned browser prompt",
        "the selected version must show its own content"
    );
    world.click(&button("View latest version")).await?;
    at_latest(world, &edit).await?;
    world.settled().await?;
    anyhow::ensure!(
        !world.path().await?.contains("versionId="),
        "View latest version must remove versionId"
    );

    pick_version(world, &first).await?;
    world.settled().await?;
    world.find(&testid("prompt-previous-version")).await?;
    world
        .click("//button[normalize-space(.)='Publish this version'][not(@disabled)]")
        .await?;
    world
        .wait_path(&format!("/factories/{project}/prompts"))
        .await?;
    world.find(&prompt_row("Versioned browser prompt")).await?;
    until("the first version to become active", || async {
        let current = ok(world, "GET", &parent, None).await?;
        Ok((current["activeVersionId"] == first.as_str()
            && current["content"] == "Content for Versioned browser prompt")
            .then_some(()))
    })
    .await?;
    Ok(())
}

pub async fn list_sorts_and_pages(world: &World) -> anyhow::Result<()> {
    let project = world.empty;
    for index in 0..51 {
        ok(
            world,
            "POST",
            "/api/stored/prompt-blocks",
            Some(json!({
                "id": format!("ui-sort-prompt-{index:02}"),
                "name": format!("Sort prompt {index:02}"),
                "description": "sorting and pagination"
            })),
        )
        .await?;
    }
    let list = format!("/factories/{project}/prompts");
    world.goto(&list).await?;
    world.settled().await?;
    world.find(&testid("prompts-page")).await?;
    world.find(&prompt_row("Sort prompt 50")).await?;
    anyhow::ensure!(
        world.count("//tr[@data-testid='prompt-row']").await? == 50,
        "the first page must hold 50 blocks"
    );
    anyhow::ensure!(
        world.count(&prompt_row("Sort prompt 00")).await? == 0,
        "the oldest block belongs on the second page"
    );
    anyhow::ensure!(
        world
            .count("//nav[@aria-label='Prompt pages']//button[@aria-label='Page 2' and @aria-current='page']")
            .await?
            == 0,
        "page 2 must not be current on the first page"
    );

    let mark = world.mark().await?;
    world
        .click("//nav[@aria-label='Prompt pages']//button[normalize-space(.)='Next']")
        .await?;
    world.find(&prompt_row("Sort prompt 00")).await?;
    anyhow::ensure!(
        world.count("//tr[@data-testid='prompt-row']").await? == 1,
        "the second page must hold the remaining block"
    );
    world
        .find("//nav[@aria-label='Prompt pages']//button[@aria-label='Page 2' and @aria-current='page']")
        .await?;
    anyhow::ensure!(
        world
            .sent(mark, "GET", "/api/stored/prompt-blocks?page=1&perPage=50")
            .await?
            == 1,
        "Next must request the second page once"
    );
    world
        .click("//nav[@aria-label='Prompt pages']//button[normalize-space(.)='Prev']")
        .await?;
    world.find(&prompt_row("Sort prompt 50")).await?;
    world
        .find("//nav[@aria-label='Prompt pages']//button[@aria-label='Page 1' and @aria-current='page']")
        .await?;

    world
        .click("//button[contains(@class,'prompt-sort')]")
        .await?;
    world.wait_path("sort=updatedAt&dir=asc").await?;
    world.settled().await?;
    world
        .find("//th[@aria-sort='ascending']//button[contains(@class,'prompt-sort')]")
        .await?;
    world.find(&prompt_row("Sort prompt 00")).await?;
    anyhow::ensure!(
        world.count("//tr[@data-testid='prompt-row']").await? == 50,
        "the ascending first page must hold 50 blocks"
    );
    world
        .click("//button[contains(@class,'prompt-sort')]")
        .await?;
    world.wait_path("sort=updatedAt&dir=desc").await?;
    world.settled().await?;
    world
        .find("//th[@aria-sort='descending']//button[contains(@class,'prompt-sort')]")
        .await?;
    world.find(&prompt_row("Sort prompt 50")).await?;
    world
        .click("//nav[@aria-label='Prompt pages']//button[normalize-space(.)='Next']")
        .await?;
    world.find(&prompt_row("Sort prompt 00")).await?;
    Ok(())
}

pub async fn edit_lists_using_agents_and_saves_conditions(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let id = create_prompt(world, "Conditional browser prompt", "rules").await?;
    ok(
        world,
        "POST",
        "/api/stored/agents",
        Some(json!({
            "id": "ui-prompt-user-agent",
            "name": "Prompt using agent",
            "instructions": [
                {"type": "text", "content": "Intro"},
                {"type": "prompt_block_ref", "id": id}
            ],
            "model": {"provider": "openai", "name": "scripted"},
            "autoPublish": true
        })),
    )
    .await?;
    let parent = format!("/api/stored/prompt-blocks/{id}");
    let edit = format!("/factories/{project}/cms/prompts/{id}/edit");
    world.goto(&edit).await?;
    world.settled().await?;
    world.find(&testid("prompt-edit-page")).await?;
    world.find("//*[@data-testid='prompt-used-by']").await?;
    let used = "//*[@data-testid='prompt-used-by']//a[contains(.,'Prompt using agent')]";
    world.find(used).await?;
    world.click(used).await?;
    world
        .wait_path(&format!("/factories/{project}/agents/ui-prompt-user-agent"))
        .await?;

    world.goto(&edit).await?;
    world.settled().await?;
    world.find(&by_id("prompt-content")).await?;
    world
        .fill(&by_id("prompt-content"), "Welcome {{plan}}")
        .await?;
    world.click(&by_id("prompt-add-variable")).await?;
    world.fill(&by_id("prompt-variable-0"), "plan").await?;
    world.click(&testid("prompt-display-conditions")).await?;
    world.find("//*[@id='prompt-conditions']").await?;
    world.wait_text("No conditions").await?;
    world
        .click("//*[@id='prompt-conditions']//button[@id='rule-add-first']")
        .await?;
    world
        .click("//*[@id='prompt-conditions']//select[@aria-label='Field']/option[@value='plan']")
        .await?;
    world.wait_text("1 rules").await?;
    world
        .fill(
            "//*[@id='prompt-conditions']//input[@aria-label='Value']",
            "pro",
        )
        .await?;
    world
        .click("//*[@id='prompt-conditions']//button[@aria-label='Close']")
        .await?;
    world
        .gone("//*[@id='prompt-conditions']//*[@id='rule-add-first']")
        .await?;
    world.wait_text("Unsaved changes").await?;
    let mark = world.mark().await?;
    world.click(&testid("prompt-save")).await?;
    world.wait_text("Draft saved").await?;
    anyhow::ensure!(
        world.sent(mark, "PATCH", &parent).await? == 1,
        "Save must patch the prompt once"
    );
    let stored = ok(world, "GET", &format!("{parent}?status=draft"), None).await?;
    anyhow::ensure!(
        stored["content"] == "Welcome {{plan}}",
        "the saved content differs: {stored}"
    );
    anyhow::ensure!(
        stored["requestContextSchema"]["properties"]["plan"]["type"] == "string",
        "the variable schema was not stored: {stored}"
    );
    let rules = &stored["rules"];
    anyhow::ensure!(
        rules["operator"] == "AND"
            && rules["conditions"].as_array().is_some_and(|conditions| {
                conditions.len() == 1
                    && conditions[0]["field"] == "plan"
                    && conditions[0]["operator"] == "EQUALS"
                    && conditions[0]["value"] == "pro"
            }),
        "the display rule was not stored: {rules}"
    );
    world.reload().await?;
    world.settled().await?;
    world.find(&testid("prompt-display-conditions")).await?;
    world.wait_text("1 rules").await?;
    world.click(&testid("prompt-display-conditions")).await?;
    world
        .find("//*[@id='prompt-conditions']//select[@aria-label='Field']/option[@value='plan' and @selected]")
        .await?;
    anyhow::ensure!(
        world
            .value("//*[@id='prompt-conditions']//input[@aria-label='Value']")
            .await?
            == "pro",
        "the stored rule value must reload"
    );

    world
        .click("//*[@id='prompt-conditions']//button[@aria-label='Remove rule']")
        .await?;
    world.wait_text("No conditions").await?;
    world
        .click("//*[@id='prompt-conditions']//button[@aria-label='Close']")
        .await?;
    world
        .gone("//*[@id='prompt-conditions']//*[@id='rule-add-first']")
        .await?;
    world.click(&testid("prompt-save")).await?;
    until("the rule removal to be stored", || async {
        let stored = ok(world, "GET", &format!("{parent}?status=draft"), None).await?;
        Ok((stored["rules"].as_object().is_none_or(|rules| {
            rules
                .get("conditions")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty)
        }))
        .then_some(()))
    })
    .await?;
    Ok(())
}

pub async fn no_project_offers_a_project_choice(world: &World) -> anyhow::Result<()> {
    world.goto("/prompts").await?;
    world.settled().await?;
    world.find(&testid("prompts-project-required")).await?;
    world
        .click("//main[@data-testid='prompts-project-required']//a[normalize-space(.)='Choose a project']")
        .await?;
    until("a factory to open", || async {
        Ok(world.path().await?.starts_with("/factories/").then_some(()))
    })
    .await?;
    world.settled().await
}
