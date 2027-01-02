use serde_json::json;

use crate::kit::{button, until, World};

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

fn testid(id: &str) -> String {
    format!("//*[@data-testid='{id}']")
}

fn labelled(label: &str) -> String {
    format!("//*[@aria-label='{label}']")
}

const STAGE: &str =
    "//article[@data-testid='card-detail']//p[starts-with(normalize-space(.),'Stage:')]";

fn flow_board(world: &World) -> String {
    format!("/factories/{}/boards/e2e-flow", world.project)
}

pub async fn seed(world: &mut World) -> Vec<String> {
    let mut notes = Vec::new();
    let root = format!("/web/factory/projects/{}", world.project);
    let phases = json!([
        {"key": "queued", "name": "Queued", "kind": "resting"},
        {"key": "held", "name": "Held", "kind": "resting"},
        {"key": "busy", "name": "Busy", "kind": "working", "nextPhases": ["held"]},
        {"key": "done", "name": "Done", "kind": "terminal", "nextPhases": ["queued"]}
    ]);
    let created = world
        .api(
            "POST",
            Some(world.project),
            &format!("{root}/boards"),
            Some(&json!({"key": "e2e-flow", "name": "E2E Flow", "phases": phases})),
        )
        .await;
    match created {
        Ok((201, _)) => {}
        Ok((status, reply)) => notes.push(format!("seed board answered {status}: {reply}")),
        Err(error) => notes.push(format!("seed board: {error:#}")),
    }
    let card = world
        .api(
            "POST",
            Some(world.project),
            &format!("{root}/work-items"),
            Some(&json!({"board": "e2e-flow", "title": "Flow card"})),
        )
        .await;
    match card {
        Ok((200, reply)) => {
            if let Some(id) = reply["workItem"]["id"].as_str() {
                world.ids.insert("flow_card_id".into(), id.to_owned());
            }
        }
        Ok((status, reply)) => notes.push(format!("seed flow card answered {status}: {reply}")),
        Err(error) => notes.push(format!("seed flow card: {error:#}")),
    }
    notes
}

fn board(world: &World) -> String {
    format!("/factories/{}/boards/work", world.project)
}

pub async fn card_is_created_edited_and_deleted(world: &World) -> anyhow::Result<()> {
    world.goto(&board(world)).await?;
    world.settled().await?;
    world.click(&button("New work item")).await?;
    world.fill(&by_id("new-card-title"), "Browser card").await?;
    world
        .fill(&by_id("new-card-description"), "made in the browser")
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Create work item")).await?;
    world.wait_text("Work item created.").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/work-items").await? == 1,
        "creating must send one request"
    );
    world
        .click("//a[normalize-space(.)='Open new work item']")
        .await?;
    world.wait_path("item=").await?;
    world.find(&testid("card-detail")).await?;
    world.wait_text("Browser card").await?;
    let card_path = world.path().await?;

    world
        .fill(&by_id("card-title"), "Browser card renamed")
        .await?;
    world.click(&button("Save")).await?;
    until("the rename to be saved", || async move {
        Ok((world.sent(mark, "PATCH", "/work-items/").await? == 1).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    anyhow::ensure!(
        world.path().await? == card_path,
        "reload changed the address"
    );
    until("the saved title to come back", || async move {
        Ok((world.value(&by_id("card-title")).await? == "Browser card renamed").then_some(()))
    })
    .await?;

    world.click(&testid("card-delete")).await?;
    world.click(&testid("card-delete-cancel")).await?;
    world.find(&testid("card-metadata")).await?;
    world.click(&testid("card-delete")).await?;
    world.click(&testid("card-delete-submit")).await?;
    world.gone(&testid("card-detail")).await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_no_text("Browser card renamed").await
}

pub async fn card_moves_to_another_stage(world: &World) -> anyhow::Result<()> {
    let item = world.seed("flow_card_id")?;
    world
        .goto(&format!("{}?item={item}", flow_board(world)))
        .await?;
    world.settled().await?;
    world.wait_text("Flow card").await?;
    let before = world.text_of(STAGE).await?;
    anyhow::ensure!(
        before.contains("Queued"),
        "the card must start in Queued: {before}"
    );
    world
        .click("//select[@id='move-phase']/option[@value='held']")
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Move work item")).await?;
    until("the move to be sent", || async move {
        Ok((world.sent(mark, "POST", "/transition").await? == 1).then_some(()))
    })
    .await?;
    until("the stage to change", || async move {
        Ok(world.text_of(STAGE).await?.contains("Held").then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    anyhow::ensure!(
        world.text_of(STAGE).await?.contains("Held"),
        "the moved stage must survive a reload"
    );
    Ok(())
}

pub async fn board_search_narrows_and_clears(world: &World) -> anyhow::Result<()> {
    world
        .api(
            "POST",
            Some(world.project),
            &format!("/web/factory/projects/{}/work-items", world.project),
            Some(&json!({"title": "Zebra findme", "description": "second", "board": "work"})),
        )
        .await
        .and_then(|(status, reply)| {
            anyhow::ensure!(
                (200..300).contains(&status),
                "seed card answered {status}: {reply}"
            );
            Ok(())
        })?;
    world.goto(&board(world)).await?;
    world.settled().await?;
    world.wait_text("2 of 2 work items").await?;
    world.fill(&by_id("board-search"), "findme").await?;
    world.click(&labelled("Search")).await?;
    world.wait_text("1 of 2 work items").await?;
    world.wait_text("Zebra findme").await?;
    world.click(&labelled("Clear search")).await?;
    world.wait_text("2 of 2 work items").await?;
    world.wait_text("E2E card").await
}

pub async fn board_sort_reorders_cards(world: &World) -> anyhow::Result<()> {
    world
        .api(
            "POST",
            Some(world.project),
            &format!("/web/factory/projects/{}/work-items", world.project),
            Some(&json!({"title": "Newest card", "description": "second", "board": "work"})),
        )
        .await?;
    world.goto(&board(world)).await?;
    world.settled().await?;
    world
        .click(&format!(
            "{}/option[@value='created-oldest']",
            by_id("board-sort")
        ))
        .await?;
    let first = "(//*[@data-testid='factory-board']//a[contains(@href,'item=')])[1]";
    until("the oldest card first", || async move {
        Ok(world
            .text_of(first)
            .await?
            .contains("E2E card")
            .then_some(()))
    })
    .await?;
    world
        .click(&format!(
            "{}/option[@value='created-newest']",
            by_id("board-sort")
        ))
        .await?;
    until("the newest card first", || async move {
        Ok(world
            .text_of(first)
            .await?
            .contains("Newest card")
            .then_some(()))
    })
    .await
}

pub async fn seed_scrap_board(world: &World) -> anyhow::Result<()> {
    let root = format!("/web/factory/projects/{}", world.project);
    let phases = json!([
        {"key": "queued", "name": "Queued", "kind": "resting"},
        {"key": "done", "name": "Done", "kind": "terminal"}
    ]);
    let (status, reply) = world
        .api(
            "POST",
            Some(world.project),
            &format!("{root}/boards"),
            Some(&json!({"key": "e2e-scrap", "name": "E2E Scrap", "phases": phases})),
        )
        .await?;
    anyhow::ensure!(status == 201, "scrap board answered {status}: {reply}");
    Ok(())
}

pub async fn board_settings_rename_persists(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/boards/e2e-flow/config"))
        .await?;
    world.settled().await?;
    world.find(&testid("board-settings-page")).await?;
    world.fill(&by_id("board-name"), "E2E Flow Renamed").await?;
    world.fill(&by_id("phase-0-name"), "Waiting room").await?;
    let mark = world.mark().await?;
    world.click(&testid("board-save")).await?;
    until("the board to be saved", || async move {
        Ok((world.sent(mark, "PATCH", "/boards/e2e-flow").await? == 1).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    until("the saved names to come back", || async move {
        Ok(
            (world.value(&by_id("board-name")).await? == "E2E Flow Renamed"
                && world.value(&by_id("phase-0-name")).await? == "Waiting room")
                .then_some(()),
        )
    })
    .await?;
    world
        .goto(&format!(
            "/factories/{project}/boards/e2e-flow?item={}",
            world.seed("flow_card_id")?
        ))
        .await?;
    world.settled().await?;
    world.wait_text("Waiting room").await
}

pub async fn board_settings_descriptions_persist(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/boards/e2e-flow/config"))
        .await?;
    world.settled().await?;
    world.find(&testid("board-settings-page")).await?;
    world
        .fill(&by_id("board-description"), "Described in the browser")
        .await?;
    world
        .fill(&by_id("phase-0-description"), "Waiting for a person")
        .await?;
    let mark = world.mark().await?;
    world.click(&testid("board-save")).await?;
    until("the descriptions to be saved", || async move {
        Ok((world.sent(mark, "PATCH", "/boards/e2e-flow").await? == 1).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    until("the saved descriptions to come back", || async move {
        Ok(
            (world.value(&by_id("board-description")).await? == "Described in the browser"
                && world.value(&by_id("phase-0-description")).await? == "Waiting for a person")
                .then_some(()),
        )
    })
    .await?;
    let (status, reply) = world
        .api(
            "GET",
            Some(project),
            &format!("/web/factory/projects/{project}/boards/e2e-flow"),
            None,
        )
        .await?;
    anyhow::ensure!(status == 200, "the saved board answered {status}: {reply}");
    anyhow::ensure!(
        reply["board"]["description"] == "Described in the browser",
        "board description not stored: {reply}"
    );
    anyhow::ensure!(
        reply["board"]["phases"][0]["description"] == "Waiting for a person",
        "phase description not stored: {reply}"
    );
    Ok(())
}

pub async fn work_board_reset_restores_the_default(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/boards/work/config"))
        .await?;
    world.settled().await?;
    world.find(&testid("board-settings-page")).await?;
    anyhow::ensure!(
        world.count(&testid("board-reset")).await? == 1,
        "the code-defined Work board must offer Reset to default"
    );
    anyhow::ensure!(
        world.count(&testid("board-delete")).await? == 0,
        "the code-defined Work board must not offer deletion"
    );
    world.fill(&by_id("board-name"), "Work Renamed").await?;
    world
        .fill(&by_id("board-description"), "Changed away from the default")
        .await?;
    world.fill(&by_id("phase-0-name"), "Renamed intake").await?;
    let mark = world.mark().await?;
    world.click(&testid("board-save")).await?;
    until("the rename to be saved", || async move {
        Ok((world.sent(mark, "PATCH", "/boards/work").await? == 1).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    until("the renamed board to come back", || async move {
        Ok((world.value(&by_id("board-name")).await? == "Work Renamed").then_some(()))
    })
    .await?;
    world.click(&testid("board-reset")).await?;
    world.find(&testid("board-reset-confirm")).await?;
    world
        .click("//section[@data-testid='board-reset-confirm']//button[normalize-space(.)='Cancel']")
        .await?;
    world.gone(&testid("board-reset-confirm")).await?;
    anyhow::ensure!(
        world.value(&by_id("board-name")).await? == "Work Renamed",
        "cancelling the reset must not change the form"
    );
    world.click(&testid("board-reset")).await?;
    let reset = world.mark().await?;
    world
        .click("//section[@data-testid='board-reset-confirm']//button[normalize-space(.)='Reset']")
        .await?;
    until("the reset to be sent", || async move {
        Ok((world.sent(reset, "POST", "/boards/work/reset").await? == 1).then_some(()))
    })
    .await?;
    world.gone(&testid("board-reset-confirm")).await?;
    until("the default name to come back", || async move {
        Ok((world.value(&by_id("board-name")).await? == "Work").then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    until("the reset to survive a reload", || async move {
        Ok((world.value(&by_id("board-name")).await? == "Work"
            && world.value(&by_id("board-description")).await?.is_empty()
            && world.value(&by_id("phase-0-name")).await? == "Intake")
            .then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "DELETE", "/boards/work").await? == 0,
        "reset must not delete the board"
    );
    Ok(())
}

pub async fn card_description_edit_and_discard(world: &World) -> anyhow::Result<()> {
    let item = world.seed("flow_card_id")?;
    let path = format!("{}?item={item}", flow_board(world));
    world.goto(&path).await?;
    world.settled().await?;
    world.find(&testid("card-detail")).await?;
    world.wait_text("Flow card").await?;
    world
        .fill(
            &by_id("card-description"),
            "a description written in the browser",
        )
        .await?;
    let mark = world.mark().await?;
    world.click(&button("Save")).await?;
    until("the description to be saved", || async move {
        Ok((world.sent(mark, "PATCH", "/work-items/").await? == 1).then_some(()))
    })
    .await?;
    world.wait_text("Saved").await?;
    world.reload().await?;
    world.settled().await?;
    until("the saved description to come back", || async move {
        Ok((world.value(&by_id("card-description")).await?
            == "a description written in the browser")
            .then_some(()))
    })
    .await?;
    world
        .fill(&by_id("card-description"), "an edit that will be discarded")
        .await?;
    world.wait_text("Unsaved changes").await?;
    let discard = world.mark().await?;
    world.click(&button("Discard changes")).await?;
    until("the edit to be discarded", || async move {
        Ok((world.value(&by_id("card-description")).await?
            == "a description written in the browser")
            .then_some(()))
    })
    .await?;
    world.wait_no_text("Unsaved changes").await?;
    anyhow::ensure!(
        world.sent(discard, "PATCH", "/work-items/").await? == 0,
        "discarding must not write to the server"
    );
    world.reload().await?;
    world.settled().await?;
    until("the saved description to still be there", || async move {
        Ok((world.value(&by_id("card-description")).await?
            == "a description written in the browser")
            .then_some(()))
    })
    .await
}

pub async fn board_is_deleted_from_settings(world: &World) -> anyhow::Result<()> {
    seed_scrap_board(world).await?;
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/boards/e2e-scrap/config"))
        .await?;
    world.settled().await?;
    world.click(&testid("board-delete")).await?;
    world.click(&testid("board-delete-cancel")).await?;
    world.gone(&testid("board-delete-confirm")).await?;
    world.click(&testid("board-delete")).await?;
    let mark = world.mark().await?;
    world.click(&testid("board-delete-submit")).await?;
    until("the settings page to be left", || async move {
        Ok((!world.path().await?.contains("e2e-scrap")).then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "DELETE", "/boards/e2e-scrap").await? == 1,
        "deleting must send one request"
    );
    let (status, _) = world
        .api(
            "GET",
            Some(project),
            &format!("/web/factory/projects/{project}/boards/e2e-scrap"),
            None,
        )
        .await?;
    anyhow::ensure!(
        status == 404,
        "the deleted board must be gone, got {status}"
    );
    Ok(())
}

pub async fn create_board_form_creates_a_board(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/new-board"))
        .await?;
    world.settled().await?;
    world.fill(&by_id("board-key"), "e2e-made").await?;
    world.fill(&by_id("board-name"), "E2E Made Board").await?;
    world.fill(&by_id("phase-0-key"), "todo").await?;
    world.fill(&by_id("phase-0-name"), "To do").await?;
    world
        .click("//button[normalize-space(.)='Add phase']")
        .await?;
    world.fill(&by_id("phase-1-key"), "done").await?;
    world.fill(&by_id("phase-1-name"), "Done").await?;
    world
        .click(&format!(
            "//select[@id='phase-1-kind']/option[@value='terminal']"
        ))
        .await?;
    let mark = world.mark().await?;
    world.click(&testid("create-board-submit")).await?;
    until("the board to open", || async move {
        Ok(world.path().await?.contains("e2e-made").then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/boards").await? == 1,
        "creating must send one request"
    );
    let (status, reply) = world
        .api(
            "GET",
            Some(project),
            &format!("/web/factory/projects/{project}/boards/e2e-made"),
            None,
        )
        .await?;
    anyhow::ensure!(status == 200, "created board answered {status}");
    anyhow::ensure!(
        reply.to_string().contains("E2E Made Board") && reply.to_string().contains("terminal"),
        "stored board lacks the typed values: {reply}"
    );
    Ok(())
}

pub async fn create_board_form_refuses_a_duplicate_key(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/new-board"))
        .await?;
    world.settled().await?;
    world.fill(&by_id("board-key"), "e2e-flow").await?;
    world.fill(&by_id("board-name"), "Duplicate").await?;
    world.fill(&by_id("phase-0-key"), "todo").await?;
    world.fill(&by_id("phase-0-name"), "To do").await?;
    world.click(&testid("create-board-submit")).await?;
    world.wait_text("Back to factory").await?;
    until("a refusal notice", || async move {
        Ok(world
            .count("//*[@role='alert']")
            .await?
            .ge(&1)
            .then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.path().await?.ends_with("/new-board"),
        "a refused create must stay on the form"
    );
    Ok(())
}

pub async fn create_board_form_phases_and_cancel(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/new-board"))
        .await?;
    world.settled().await?;
    world.find(&testid("create-board-form")).await?;
    world.click(&button("Create board")).await?;
    world.wait_text("Give the board a key.").await?;
    world.fill(&by_id("board-key"), "e2e-remove").await?;
    world.wait_no_text("Give the board a key.").await?;
    world.fill(&by_id("board-name"), "E2E Remove").await?;
    world
        .fill(&by_id("board-description"), "Board description")
        .await?;
    world.fill(&by_id("phase-0-key"), "todo").await?;
    world.fill(&by_id("phase-0-name"), "To do").await?;
    world
        .fill(&by_id("phase-0-description"), "Phase description")
        .await?;
    world.click(&button("Add phase")).await?;
    world.find(&by_id("phase-1-key")).await?;
    world.fill(&by_id("phase-1-key"), "doing").await?;
    world.fill(&by_id("phase-1-name"), "Doing").await?;
    world.click(&button("Remove phase 2")).await?;
    world.gone(&by_id("phase-1-key")).await?;
    world
        .find(&format!("//*[@data-testid='create-board-phases']//li"))
        .await?;
    anyhow::ensure!(
        world
            .count("//*[@data-testid='create-board-phases']//li")
            .await?
            == 1,
        "removing the second phase leaves one row"
    );
    anyhow::ensure!(
        world
            .count(&format!("{}[not(@disabled)]", button("Remove phase 1")))
            .await?
            == 0,
        "the last phase cannot be removed"
    );
    world.click(&button("Cancel")).await?;
    until("the factory home", || async move {
        Ok((world.path().await? == format!("/factories/{project}")).then_some(()))
    })
    .await?;
    let (status, body) = world
        .api(
            "GET",
            Some(project),
            &format!("/web/factory/projects/{project}/boards/e2e-remove"),
            None,
        )
        .await?;
    anyhow::ensure!(
        status == 404,
        "Cancel must not create the board, got {status}: {body}"
    );

    world
        .goto(&format!("/factories/{project}/new-board"))
        .await?;
    world.settled().await?;
    world.fill(&by_id("board-key"), "e2e-remove").await?;
    world.fill(&by_id("board-name"), "E2E Remove").await?;
    world.fill(&by_id("phase-0-key"), "todo").await?;
    world.fill(&by_id("phase-0-name"), "To do").await?;
    world.click(&button("Add phase")).await?;
    world.find(&by_id("phase-1-key")).await?;
    world.fill(&by_id("phase-1-key"), "doing").await?;
    world.fill(&by_id("phase-1-name"), "Doing").await?;
    world.click(&testid("create-board-submit")).await?;
    until("the new board to open", || async move {
        Ok(
            (world.path().await? == format!("/factories/{project}/boards/e2e-remove"))
                .then_some(()),
        )
    })
    .await?;
    world.settled().await?;
    world.wait_text("E2E Remove").await?;
    world.wait_text("To do").await?;
    world.wait_text("Doing").await?;
    Ok(())
}

pub async fn intake_board_order_persists(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/boards/e2e-flow/intake"))
        .await?;
    world.settled().await?;
    world.wait_text("Intake routing").await?;
    let rows = "//*[@data-testid='intake-board-row']";
    until("two boards to be ordered", || async move {
        Ok((world.count(rows).await? >= 2).then_some(()))
    })
    .await?;
    let first = world.text_of(&format!("({rows})[1]")).await?;
    world
        .click(&format!(
            "({rows})[1]//button[normalize-space(.)='Check later']"
        ))
        .await?;
    let mark = world.mark().await?;
    world
        .click("//button[normalize-space(.)='Save order']")
        .await?;
    until("the order request", || async move {
        Ok((world.sent(mark, "PUT", "/intake-order").await? == 1).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    let first = first.as_str();
    until("the first board to change", || async move {
        Ok((world.text_of(&format!("({rows})[1]")).await? != first).then_some(()))
    })
    .await
}

pub async fn intake_controls_switch_toggle_reorder_and_discard(
    world: &World,
) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/boards/e2e-flow/intake"))
        .await?;
    world.settled().await?;
    for name in ["E2E controls A", "E2E controls B"] {
        world.click(&testid("intake-new-rule")).await?;
        world.fill(&by_id("draft-name"), name).await?;
        world
            .click("//select[@id='draft-target-board']/option[@value='e2e-flow']")
            .await?;
        world
            .click("//form[@data-testid='intake-draft-form']//input[@name='work_item.opened']")
            .await?;
        let mark = world.mark().await?;
        world
            .click("//button[normalize-space(.)='Create rule']")
            .await?;
        until("the rule to be created", || async move {
            Ok((world.sent(mark, "POST", "/intake-routes").await? == 1).then_some(()))
        })
        .await?;
        world.wait_text(name).await?;
    }
    world.reload().await?;
    world.settled().await?;

    world
        .click("//select[@data-testid='intake-board-filter']/option[@value='work']")
        .await?;
    world.wait_path("/work/intake").await?;
    world.settled().await?;
    world
        .click("//select[@data-testid='intake-board-filter']/option[@value='e2e-flow']")
        .await?;
    world.wait_path("/boards/e2e-flow/intake").await?;
    world.settled().await?;

    let row_b = "//*[@data-testid='intake-route'][contains(.,'E2E controls B')]";
    let mark = world.mark().await?;
    world
        .click(&format!(
            "{row_b}//button[normalize-space(.)='Check earlier']"
        ))
        .await?;
    until("the reorder request", || async move {
        Ok((world.sent(mark, "POST", "/intake-routes/reorder").await? == 1).then_some(()))
    })
    .await?;

    let mark = world.mark().await?;
    world
        .click(&format!("{row_b}//*[@data-testid='intake-route-enabled']"))
        .await?;
    until("the enabled toggle to be saved", || async move {
        Ok((world.sent(mark, "PATCH", "/intake-routes/").await? == 1).then_some(()))
    })
    .await?;
    world
        .find(
            "//*[@data-testid='intake-route'][contains(.,'E2E controls B')][@data-enabled='false']",
        )
        .await?;

    let rows = "//*[@data-testid='intake-board-row']";
    until("two boards to be ordered", || async move {
        Ok((world.count(rows).await? >= 2).then_some(()))
    })
    .await?;
    let first = world.text_of(&format!("({rows})[1]")).await?;
    world
        .click(&format!(
            "({rows})[1]//button[normalize-space(.)='Check later']"
        ))
        .await?;
    world.find(&testid("intake-order-bar")).await?;
    let mark = world.mark().await?;
    world
        .click("//button[normalize-space(.)='Discard']")
        .await?;
    world.gone(&testid("intake-order-bar")).await?;
    anyhow::ensure!(
        world.text_of(&format!("({rows})[1]")).await? == first,
        "discarding the board order must restore it"
    );
    anyhow::ensure!(
        world.sent(mark, "PUT", "/intake-order").await? == 0,
        "discarding must not save the order"
    );
    Ok(())
}

pub async fn phase_settings_page_shows_the_phase(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/boards/e2e-flow/config/held"))
        .await?;
    world.settled().await?;
    world.find(&testid("board-settings-page")).await?;
    until("the held phase to be listed", || async move {
        Ok(world.body_text().await?.contains("Key held").then_some(()))
    })
    .await
}

pub async fn intake_rule_create_edit_delete(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/boards/e2e-flow/intake"))
        .await?;
    world.settled().await?;
    world.click(&testid("intake-new-rule")).await?;
    world.fill(&by_id("draft-name"), "E2E opened rule").await?;
    world
        .click("//select[@id='draft-target-board']/option[@value='e2e-flow']")
        .await?;
    world
        .click("//form[@data-testid='intake-draft-form']//input[@name='work_item.opened']")
        .await?;
    let mark = world.mark().await?;
    world
        .click("//button[normalize-space(.)='Create rule']")
        .await?;
    world.wait_text("E2E opened rule").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/intake-routes").await? == 1,
        "creating must send one request"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("E2E opened rule").await?;

    let row = "//*[@data-testid='intake-route'][contains(.,'E2E opened rule')]";
    world
        .click(&format!("{row}//button[normalize-space(.)='Edit']"))
        .await?;
    world
        .fill("//input[starts-with(@id,'edit-name-')]", "E2E renamed rule")
        .await?;
    let mark = world.mark().await?;
    world
        .click("//button[normalize-space(.)='Save rule']")
        .await?;
    until("the patch request", || async move {
        Ok((world.sent(mark, "PATCH", "/intake-routes/").await? == 1).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("E2E renamed rule").await?;

    world
        .click(&format!(
            "//*[@data-testid='intake-route'][contains(.,'E2E renamed rule')]//button[normalize-space(.)='Edit']"
        ))
        .await?;
    let mark = world.mark().await?;
    world
        .click("//button[normalize-space(.)='Delete rule']")
        .await?;
    until("the delete request", || async move {
        Ok((world.sent(mark, "DELETE", "/intake-routes/").await? == 1).then_some(()))
    })
    .await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_no_text("E2E renamed rule").await
}

pub async fn intake_item_test_and_unsaved_retest(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let card = world.seed("flow_card_id")?;
    world
        .goto(&format!("/factories/{project}/boards/e2e-flow/intake"))
        .await?;
    world.settled().await?;
    world.click(&testid("intake-new-rule")).await?;
    world.fill(&by_id("draft-name"), "E2E retest rule").await?;
    world
        .click("//select[@id='draft-target-board']/option[@value='e2e-flow']")
        .await?;
    world
        .click("//form[@data-testid='intake-draft-form']//input[@name='work_item.opened']")
        .await?;
    world
        .click("//button[normalize-space(.)='Create rule']")
        .await?;
    world.wait_text("E2E retest rule").await?;

    world
        .click("//details[contains(@class,'intake-tester')]/summary")
        .await?;
    world.fill(&by_id("intake-test-subject"), &card).await?;
    let mark = world.mark().await?;
    world
        .click("//button[normalize-space(.)='Test item']")
        .await?;
    world.wait_text("Flow card").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/intake/test").await? >= 1,
        "testing an item must send a test request"
    );

    let row = "//*[@data-testid='intake-route'][contains(.,'E2E retest rule')]";
    world
        .click(&format!("{row}//button[normalize-space(.)='Edit']"))
        .await?;
    let mark = world.mark().await?;
    world.click("//input[@name='work_item.updated']").await?;
    world.find("//*[@data-testid='intake-rule-retest']").await?;
    world.wait_text("With your changes").await?;
    anyhow::ensure!(
        world.sent(mark, "PATCH", "/intake-routes/").await? == 0
            && world.sent(mark, "POST", "/intake-routes").await? == 0,
        "a retest must not save the rule"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("E2E retest rule").await?;
    Ok(())
}
