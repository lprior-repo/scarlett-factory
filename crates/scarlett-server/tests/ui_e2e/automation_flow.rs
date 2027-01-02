use serde_json::{json, Value};

use crate::kit::{button, until, World};

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

fn dialog_button(name: &str) -> String {
    format!("//*[@role='alertdialog' or self::dialog]//button[normalize-space(.)='{name}']")
}

fn option_of(select: &str, value: &str) -> String {
    format!("//select[@id='{select}']/option[@value='{value}']")
}

fn checkbox(label: &str) -> String {
    format!("//label[contains(normalize-space(.),'{label}')]/input[@type='checkbox']")
}

const ENVIRONMENT: &str = "e2e-env";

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

fn sleeper(id: &str, milliseconds: u64) -> Value {
    json!({
        "id": id,
        "inputSchema": {"type": "object"},
        "outputSchema": {"type": "object"},
        "graph": [{"type": "sleep", "id": "pause", "duration": milliseconds}]
    })
}

async fn make_run(world: &World, workflow: &str) -> anyhow::Result<String> {
    let run = format!("seed-{workflow}");
    ok(
        world,
        "POST",
        &format!("/api/workflows/{workflow}/create-run?runId={run}"),
        Some(json!({})),
    )
    .await?;
    ok(
        world,
        "POST",
        &format!("/api/workflows/{workflow}/start?runId={run}"),
        Some(json!({"inputData": {}})),
    )
    .await?;
    Ok(run)
}

fn automation_body(id: &str, name: &str, triggers: Value) -> Value {
    json!({
        "id": id,
        "name": name,
        "environment_id": ENVIRONMENT,
        "target": {"kind": "git", "repo": "acme/orders", "branch": "main"},
        "workflow": "e2e-quick",
        "triggers": triggers
    })
}

pub async fn seed(world: &mut World) -> Vec<String> {
    let mut notes = Vec::new();
    for (id, ms) in [("e2e-slow", 120_000u64), ("e2e-quick", 10)] {
        if let Err(error) = ok(
            world,
            "POST",
            "/api/stored/workflows",
            Some(sleeper(id, ms)),
        )
        .await
        {
            notes.push(format!("seed workflow {id}: {error:#}"));
        }
    }
    world.ids.insert("workflow_id".into(), "e2e-slow".into());
    match make_run(world, "e2e-quick").await {
        Ok(run) => {
            world.ids.insert("run_id".into(), run);
        }
        Err(error) => notes.push(format!("seed run: {error:#}")),
    }
    let environment = json!({
        "id": ENVIRONMENT,
        "provider": "docker",
        "image": {"docker": "alpine:3"},
        "resources": {},
        "network": {"mode": "allow_all", "allow": []},
        "lifecycle": {"preserve": false, "stop_on_terminal": true, "auto_stop": null},
        "labels": {},
        "env": {}
    });
    if let Err(error) = ok(world, "POST", "/api/v1/environments", Some(environment)).await {
        notes.push(format!("seed environment: {error:#}"));
    }
    let triggers = json!([{"id": "api", "type": "api", "enabled": true}]);
    if let Err(error) = ok(
        world,
        "POST",
        "/api/v1/automations",
        Some(automation_body("e2e-manual", "E2E Manual", triggers)),
    )
    .await
    {
        notes.push(format!("seed manual automation: {error:#}"));
    }
    let triggers =
        json!([{"id": "nightly", "type": "schedule", "enabled": true, "expression": "0 3 * * *"}]);
    match ok(
        world,
        "POST",
        "/api/v1/automations",
        Some(automation_body("e2e-nightly", "E2E Nightly", triggers)),
    )
    .await
    {
        Ok(_) => {
            world
                .ids
                .insert("automation_id".into(), "e2e-nightly".into());
        }
        Err(error) => notes.push(format!("seed scheduled automation: {error:#}")),
    }
    let run_at = chrono_now_ms() + 86_400_000;
    let schedule = json!({
        "id": "e2e-once",
        "workflowId": "code-agent-input-processor",
        "runAt": run_at,
        "inputData": {}
    });
    match ok(world, "POST", "/api/schedules", Some(schedule)).await {
        Ok(reply) => {
            let id = reply["id"]
                .as_str()
                .unwrap_or("schedule_e2e-once")
                .to_owned();
            world.ids.insert("schedule_id".into(), id);
        }
        Err(error) => notes.push(format!("seed schedule: {error:#}")),
    }
    notes
}

fn chrono_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

pub async fn workflow_page_starts_a_run(world: &World) -> anyhow::Result<()> {
    world.goto("/workflows/e2e-quick").await?;
    world.settled().await?;
    world.fill(&by_id("workflow-input"), "{}").await?;
    world.click(&button("Start run")).await?;
    world.wait_path("/runs/").await?;
    world.wait_text("Workflow run").await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("Workflow run").await
}

pub async fn workflow_catalog_and_run_navigation(world: &World) -> anyhow::Result<()> {
    let workflow = "e2e-quick";
    let run = world.seed("run_id")?;
    let mark = world.mark().await?;
    world.goto("/workflows").await?;
    world.settled().await?;
    anyhow::ensure!(
        world
            .sent(mark, "GET", "/api/workflows?partial=true")
            .await?
            == 1,
        "the catalog must request the partial workflow representation"
    );
    world
        .click(&format!("//main//a[normalize-space(.)='{workflow}']"))
        .await?;
    world.wait_path(&format!("/workflows/{workflow}")).await?;
    world.wait_text("Start a run").await?;
    let mark = world.mark().await?;
    world
        .click("//a[normalize-space(.)='Workflow runs']")
        .await?;
    world
        .wait_path(&format!("/workflows/{workflow}/runs"))
        .await?;
    world.wait_text("Workflow runs").await?;
    until("the scoped run list request", || async {
        Ok((world
            .sent(
                mark,
                "GET",
                &format!("/api/workflows/{workflow}/runs?summary=true"),
            )
            .await?
            == 1)
            .then_some(()))
    })
    .await?;
    world
        .click(&format!("//main//a[normalize-space(.)='{run}']"))
        .await?;
    world
        .wait_path(&format!("/workflows/{workflow}/runs/{run}"))
        .await?;
    world.wait_text("Workflow run").await?;
    world.wait_text(&run).await?;
    let mark = world.mark().await?;
    world.click(&button("Refresh run")).await?;
    let run_path = format!("/api/workflows/{workflow}/runs/{run}");
    let run_path = run_path.as_str();
    until("the run detail refresh", || async move {
        Ok((world
            .sent(
                mark,
                "GET",
                run_path,
            )
            .await?
            >= 1)
            .then_some(()))
    })
    .await?;
    world
        .click("//a[normalize-space(.)='Back to workflow runs']")
        .await?;
    world
        .wait_path(&format!("/workflows/{workflow}/runs"))
        .await?;
    world
        .click("//a[normalize-space(.)='All workflows']")
        .await?;
    world.wait_path("/workflows").await?;
    world.wait_text("Workflows").await
}

pub async fn failed_start_offers_the_prepared_run(world: &World) -> anyhow::Result<()> {
    let workflow = world.seed("workflow_id")?;
    let definition = format!("/workflows/{workflow}");
    world.goto(&definition).await?;
    world.settled().await?;
    world.fill(&by_id("workflow-input"), "{}").await?;
    world.fail("/start", 500).await?;
    let mark = world.mark().await?;
    world.click(&button("Start run")).await?;
    world.wait_text("View prepared run").await?;
    anyhow::ensure!(
        world.path().await? == definition,
        "a failed start must remain on the workflow definition"
    );
    anyhow::ensure!(
        world.sent(mark, "POST", "/create-run").await? == 1
            && world.sent(mark, "POST", "/start").await? == 1,
        "a start must prepare and start exactly one run"
    );
    world.heal().await?;
    world
        .click("//a[normalize-space(.)='View prepared run']")
        .await?;
    world.wait_path("/runs/").await?;
    world.wait_text("Workflow run").await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("Workflow run").await
}

pub async fn sandbox_project_picker_and_view_tabs(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let run = world.seed("run_id")?;
    let workflow = "e2e-quick";
    let sandbox = format!("/workflows/{workflow}/runs/{run}/sandbox");
    let mark = world.mark().await?;
    world.goto(&sandbox).await?;
    world.settled().await?;
    world.wait_text("Project required").await?;
    anyhow::ensure!(
        world.sent(mark, "GET", "/sandbox").await? == 0,
        "the sandbox must not load before a project is chosen"
    );
    world
        .click(&format!(
            "//select[@id='run-project-picker']/option[@value='{project}']"
        ))
        .await?;
    world
        .find("//*[@role='tablist' and @aria-label='Sandbox view']")
        .await?;
    world.find(&button("Services")).await?;
    let mark = world.mark().await?;
    world.click(&button("Services")).await?;
    world.wait_path(&format!("{sandbox}?mode=services")).await?;
    world
        .find("//section[@aria-label='Sandbox services']")
        .await?;
    until("the services request", || async move {
        Ok((world.sent(mark, "GET", "/sandbox/services").await? >= 1).then_some(()))
    })
    .await?;
    let mark = world.mark().await?;
    world.click(&button("Filesystem")).await?;
    world
        .wait_path(&format!("{sandbox}?mode=filesystem"))
        .await?;
    world.find("//section[@aria-label='Filesystem']").await?;
    until("the sandbox directory request", || async move {
        Ok((world.sent(mark, "GET", "/sandbox/files").await? >= 1).then_some(()))
    })
    .await?;
    world.click(&button("Terminal")).await?;
    world.wait_path(&sandbox).await?;
    world.find(&button("Reconnect terminal")).await?;
    world
        .find("//a[@aria-label='Open terminal in new tab']")
        .await?;
    let href = world
        .attribute("//a[@aria-label='Open terminal in new tab']", "href")
        .await?;
    anyhow::ensure!(
        href.as_deref()
            == Some(
                format!("/workflows/{workflow}/runs/{run}/terminal/full?project={project}")
                    .as_str()
            ),
        "the full terminal must retain the selected project: {href:?}"
    );
    world
        .find("//a[normalize-space(.)='Run workspaces']")
        .await?;
    world.click("//a[normalize-space(.)='Run details']").await?;
    world
        .wait_path(&format!("/workflows/{workflow}/runs/{run}"))
        .await?;
    world.wait_text("Workflow run").await
}

pub async fn workflow_page_rejects_bad_input(world: &World) -> anyhow::Result<()> {
    world.goto("/workflows/e2e-quick").await?;
    world.settled().await?;
    world.fill(&by_id("workflow-input"), "{not json").await?;
    let mark = world.mark().await?;
    world.click(&button("Start run")).await?;
    world.settled().await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/start").await? == 0,
        "invalid JSON input must not start a run"
    );
    anyhow::ensure!(
        !world.path().await?.contains("/runs/"),
        "invalid JSON input must stay on the workflow page"
    );
    Ok(())
}

pub async fn automations_create_edit_and_delete(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/automations"))
        .await?;
    world.settled().await?;
    world.wait_text("E2E Manual").await?;
    world
        .click("//a[normalize-space(.)='New automation']")
        .await?;
    world.wait_path("/automations/new").await?;
    world.fill(&by_id("automation-name"), "E2E Created").await?;
    world.wait_no_text("Couldn't create").await?;
    world
        .click(&option_of("automation-environment", ENVIRONMENT))
        .await?;
    world
        .fill(&by_id("automation-repository"), "acme/orders")
        .await?;
    world
        .fill(&by_id("automation-workflow"), "e2e-quick")
        .await?;
    world.click(&checkbox("Enable scheduled triggers")).await?;
    world.fill(&by_id("automation-cron"), "15 4 * * *").await?;
    let mark = world.mark().await?;
    world.click("//*[@data-testid='automation-submit']").await?;
    world.wait_path("/automations").await?;
    world.wait_text("E2E Created").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/v1/automations").await? == 1,
        "saving must send one create request"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("E2E Created").await?;
    world.wait_text("15 4 * * *").await?;

    let row = "//tr[.//a[normalize-space(.)='E2E Created']]";
    world
        .click(&format!("{row}//a[normalize-space(.)='Edit']"))
        .await?;
    world.wait_path("/edit").await?;
    world.wait_text("Edit automation").await?;
    world.fill(&by_id("automation-name"), "E2E Renamed").await?;
    world.click(&checkbox("Enable scheduled triggers")).await?;
    let mark = world.mark().await?;
    world.click("//*[@data-testid='automation-submit']").await?;
    until("the rename to be saved", || async move {
        Ok((world.sent(mark, "PUT", "/api/v1/automations/").await? >= 1).then_some(()))
    })
    .await?;
    world.wait_text("E2E Renamed").await?;
    world.wait_no_text("E2E Created").await?;

    let row = "//tr[.//a[normalize-space(.)='E2E Renamed']]";
    world
        .click(&format!("{row}//button[normalize-space(.)='Delete']"))
        .await?;
    world.wait_text("Delete automation?").await?;
    world.click(&dialog_button("Cancel")).await?;
    world.wait_no_text("Delete automation?").await?;
    world.wait_text("E2E Renamed").await?;
    world
        .click(&format!("{row}//button[normalize-space(.)='Delete']"))
        .await?;
    world.click(&dialog_button("Delete")).await?;
    world.wait_text("Automation deleted.").await?;
    world.wait_no_text("E2E Renamed").await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_no_text("E2E Renamed").await
}

pub async fn automation_form_shows_failure(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/automations/new"))
        .await?;
    world.settled().await?;
    world.fill(&by_id("automation-name"), "E2E Manual").await?;
    world.fill(&by_id("automation-id"), "e2e-manual").await?;
    world
        .click(&option_of("automation-environment", ENVIRONMENT))
        .await?;
    world
        .fill(&by_id("automation-repository"), "acme/orders")
        .await?;
    world
        .fill(&by_id("automation-workflow"), "e2e-quick")
        .await?;
    world.click("//*[@data-testid='automation-submit']").await?;
    world
        .find("//*[@data-testid='automation-form-error']")
        .await?;
    anyhow::ensure!(
        world.path().await?.ends_with("/automations/new"),
        "a rejected create must keep the form open"
    );
    Ok(())
}

pub async fn automation_runs_from_the_list(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/automations"))
        .await?;
    world.settled().await?;
    let row = "//tr[.//a[normalize-space(.)='E2E Manual']]";
    world
        .click(&format!("{row}//button[@aria-label='Run automation']"))
        .await?;
    world.wait_text("Run automation?").await?;
    world.click(&dialog_button("Cancel")).await?;
    world.wait_no_text("Run automation?").await?;
    let mark = world.mark().await?;
    world
        .click(&format!("{row}//button[@aria-label='Run automation']"))
        .await?;
    world.click(&dialog_button("Run")).await?;
    world.wait_path("/runs/").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/runs").await? == 1,
        "one confirmation must start exactly one run"
    );
    Ok(())
}

pub async fn automation_schedule_chip_pauses_and_resumes(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/automations"))
        .await?;
    world.settled().await?;
    let pause = "//button[@aria-label='Pause schedule nightly for E2E Nightly']";
    world.click(pause).await?;
    world.wait_text("Paused").await?;
    world.reload().await?;
    world.settled().await?;
    world.wait_text("Paused").await?;
    world
        .click("//button[@aria-label='Resume schedule nightly for E2E Nightly']")
        .await?;
    world.wait_no_text("Paused").await
}

pub async fn schedule_detail_toggles(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let schedule = world.seed("schedule_id")?;
    world
        .goto(&format!("/factories/{project}/schedules/{schedule}"))
        .await?;
    world.settled().await?;
    let path = format!("/api/schedules/{schedule}");
    let pause = "//*[@data-testid='schedule-toggle-button' and normalize-space(.)='Pause']";
    let resume = "//*[@data-testid='schedule-toggle-button' and normalize-space(.)='Resume']";
    world.click(pause).await?;
    world.wait_text("Schedule paused").await?;
    let (status, paused) = world.api("GET", Some(project), &path, None).await?;
    anyhow::ensure!(status == 200 && paused["status"] == "paused", "pause was not persisted");
    world.reload().await?;
    world.click(resume).await?;
    world.wait_text("Schedule resumed").await?;
    let (status, active) = world.api("GET", Some(project), &path, None).await?;
    anyhow::ensure!(status == 200 && active["status"] == "active", "resume was not persisted");
    world.find(pause).await?;
    Ok(())
}
