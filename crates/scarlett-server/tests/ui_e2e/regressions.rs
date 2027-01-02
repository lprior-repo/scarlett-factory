use serde_json::json;

use crate::data_eval::{by_id, ok, scorer_payload};
use crate::kit::{button, until, World};

pub async fn scorer_view_latest_then_save_keeps_latest(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let created = ok(
        world,
        "POST",
        "/api/stored/scorers",
        Some(scorer_payload("Regress Scorer")),
    )
    .await?;
    let id = created["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no scorer id: {created}"))?
        .to_owned();
    let path = format!("/api/stored/scorers/{id}");
    ok(
        world,
        "PATCH",
        &path,
        Some(json!({"instructions": "Latest instructions."})),
    )
    .await?;
    let versions = ok(world, "GET", &format!("{path}/versions"), None).await?;
    let first = versions["versions"]
        .as_array()
        .and_then(|all| all.last())
        .and_then(|v| v["id"].as_str())
        .ok_or_else(|| anyhow::anyhow!("scorer has no versions: {versions}"))?
        .to_owned();
    world
        .goto(&format!(
            "/factories/{project}/scorers/{id}/edit?versionId={first}"
        ))
        .await?;
    world.settled().await?;
    world.wait_text("View latest version").await?;
    let old = world.value(&by_id("s15-instructions")).await?;
    anyhow::ensure!(
        old == "Score the answer from 0 to 1.",
        "version v1 must show its own instructions, shows {old:?}"
    );
    world.click(&button("View latest version")).await?;
    until("the latest instructions in the editor", || async {
        Ok(
            (world.value(&by_id("s15-instructions")).await? == "Latest instructions.")
                .then_some(()),
        )
    })
    .await?;
    world.click(&button("Save")).await?;
    world.settled().await?;
    let draft = ok(world, "GET", &format!("{path}?status=draft"), None).await?;
    anyhow::ensure!(
        draft["instructions"] == "Latest instructions.",
        "saving the latest version must not bring back v1: {draft}"
    );
    Ok(())
}

pub async fn memory_settings_send_no_write_on_open(world: &World) -> anyhow::Result<()> {
    world
        .goto(&format!(
            "/factories/{}/settings/factory-memory",
            world.project
        ))
        .await?;
    world.settled().await?;
    world.wait_text("Memory").await?;
    world.settled().await?;
    let writes: Vec<String> = world
        .requests()
        .await?
        .into_iter()
        .filter(|r| r.method != "GET")
        .map(|r| r.describe())
        .collect();
    anyhow::ensure!(
        writes.is_empty(),
        "opening memory settings must not write anything: {writes:?}"
    );
    Ok(())
}

pub async fn experiment_create_preselects_the_dataset_from_the_link(
    world: &World,
) -> anyhow::Result<()> {
    let dataset = world.seed("dataset_id")?;
    world
        .goto(&format!(
            "/factories/{}/experiments?dataset={dataset}",
            world.project
        ))
        .await?;
    world.settled().await?;
    if world.count(&by_id("experiment-dataset")).await? == 0 {
        world.click(&button("New experiment")).await?;
    }
    let shown = world.value(&by_id("experiment-dataset")).await?;
    anyhow::ensure!(
        shown == dataset,
        "the dataset select must show the linked dataset {dataset}, shows {shown:?}"
    );
    world
        .fill(&by_id("experiment-name"), "From the link")
        .await?;
    world
        .fill(&by_id("experiment-target-id"), "e2e-agent")
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Run experiment")).await?;
    until("the experiment request", || async {
        Ok((world
            .sent(
                mark,
                "POST",
                &format!("/api/datasets/{dataset}/experiments"),
            )
            .await?
            == 1)
            .then_some(()))
    })
    .await
}

pub async fn platform_sections_switch_without_a_panic(world: &World) -> anyhow::Result<()> {
    let index = format!("/factories/{}/settings/platform", world.project);
    world.goto(&index).await?;
    world.settled().await?;
    let links = "//main//a[contains(@href,'/settings/')]";
    let total = world.count(links).await?;
    anyhow::ensure!(total >= 3, "the platform index links only {total} sections");
    for position in 1..=total.min(5) {
        let xpath = format!("({links})[{position}]");
        let target = world.attribute(&xpath, "href").await?.unwrap_or_default();
        world.click(&xpath).await?;
        world.settled().await?;
        anyhow::ensure!(
            world.path().await? != index,
            "clicking {target} stayed on the index"
        );
        anyhow::ensure!(
            world.count("(//h1)[1]").await? == 1,
            "no title after opening {target}"
        );
        world.ui.evaluate("history.back()").await?;
        world.settled().await?;
        until("the index to come back", || async {
            Ok((world.count(links).await? == total).then_some(()))
        })
        .await?;
    }
    Ok(())
}

pub async fn prompt_save_keeps_the_original_variable_schema(world: &World) -> anyhow::Result<()> {
    let schema = json!({
        "type": "object",
        "properties": {
            "count": {"type": "integer", "minimum": 1},
            "tone": {"type": "string", "enum": ["calm", "loud"]}
        },
        "required": ["count"]
    });
    let created = ok(
        world,
        "POST",
        "/api/stored/prompt-blocks",
        Some(json!({
            "name": "Schema prompt",
            "description": "before",
            "content": "Say {{count}} things in a {{tone}} way",
            "requestContextSchema": schema
        })),
    )
    .await?;
    let id = created["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no prompt id: {created}"))?
        .to_owned();
    world
        .goto(&format!(
            "/factories/{}/cms/prompts/{id}/edit",
            world.project
        ))
        .await?;
    world.settled().await?;
    world.fill(&by_id("prompt-description"), "after").await?;
    world.click(&crate::kit::testid("prompt-save")).await?;
    until("the saved description", || async {
        let block = ok(
            world,
            "GET",
            &format!("/api/stored/prompt-blocks/{id}?status=draft"),
            None,
        )
        .await?;
        Ok((block["description"] == "after").then_some(()))
    })
    .await?;
    let block = ok(
        world,
        "GET",
        &format!("/api/stored/prompt-blocks/{id}?status=draft"),
        None,
    )
    .await?;
    let saved = &block["requestContextSchema"];
    anyhow::ensure!(
        saved == &schema,
        "saving must not rewrite the variable schema: {saved}"
    );
    Ok(())
}

pub async fn new_rule_form_targets_the_board_it_was_opened_on(world: &World) -> anyhow::Result<()> {
    world
        .goto(&format!(
            "/factories/{}/boards/e2e-flow/intake",
            world.project
        ))
        .await?;
    world.settled().await?;
    world.click(&button("New rule")).await?;
    let shown = world.value(&by_id("draft-target-board")).await?;
    anyhow::ensure!(
        shown == "e2e-flow",
        "the target board must be the board the rule was opened on, the select shows {shown:?}"
    );
    Ok(())
}
