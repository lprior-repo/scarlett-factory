use serde_json::json;
use uuid::Uuid;

use crate::kit::{until, World};

const QUESTION: &str = "name: release-question\nfinish: review\nnodes:\n  review:\n    step: ask\n    config: {question: 'Which release should ship?'}\n";
const SLOW: &str = "name: slow\nfinish: wait\nnodes:\n  wait:\n    step: process\n    config: {command: 'sleep 120'}\n";

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

fn class(name: &str) -> String {
    format!("//*[contains(@class,'{name}')]")
}

async fn start(world: &World, source: &str) -> anyhow::Result<String> {
    let body = json!({"source": source, "request_id": Uuid::new_v4(), "approved": true});
    let project = world.project;
    let (status, reply) = world
        .api(
            "POST",
            Some(project),
            &format!("/api/flow/{project}/runs"),
            Some(&body),
        )
        .await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "start answered {status}: {reply}"
    );
    reply["run_id"]
        .as_str()
        .or_else(|| reply["runId"].as_str())
        .or_else(|| reply["id"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("start returned no run id: {reply}"))
}

async fn inspect(world: &World, run: &str) -> anyhow::Result<()> {
    world.goto("/workflows").await?;
    world.settled().await?;
    world
        .fill(&by_id("native-project-id"), &world.project.to_string())
        .await?;
    world.fill(&by_id("native-run-id"), run).await?;
    world
        .click("//button[normalize-space(.)='Inspect native run']")
        .await?;
    world.wait_text(run).await
}

pub async fn native_question_is_answered(world: &World) -> anyhow::Result<()> {
    let run = start(world, QUESTION).await?;
    inspect(world, &run).await?;
    until("the question to appear", || async {
        world.click(&by_id("native-refresh")).await?;
        Ok(world
            .body_text()
            .await?
            .contains("Which release should ship?")
            .then_some(()))
    })
    .await?;
    world
        .fill(&class("native-answer-value"), "Release 27 blue")
        .await?;
    world.click(&class("native-answer-review")).await?;
    world.wait_text("Confirm answer").await?;
    let mark = world.mark().await?;
    world.click(&class("native-answer-confirm")).await?;
    world.wait_text("Answer queued").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/flow/").await? == 1,
        "confirming must send one request"
    );
    until("the run to finish with the answer", || async {
        world.click(&by_id("native-refresh")).await?;
        Ok(world
            .body_text()
            .await?
            .contains("Release 27 blue")
            .then_some(()))
    })
    .await?;
    world.reload().await?;
    Ok(())
}

pub async fn native_run_is_cancelled(world: &World) -> anyhow::Result<()> {
    let run = start(world, SLOW).await?;
    inspect(world, &run).await?;
    until("the cancel button to be enabled", || async {
        world.click(&by_id("native-refresh")).await?;
        Ok((world.count(&by_id("native-cancel")).await? == 1).then_some(()))
    })
    .await?;
    world.click(&by_id("native-cancel")).await?;
    world.click(&by_id("native-cancel-dismiss")).await?;
    world.click(&by_id("native-cancel")).await?;
    let mark = world.mark().await?;
    world.click(&by_id("native-cancel-confirm")).await?;
    world.wait_text("Cancellation queued").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/flow/").await? == 1,
        "confirming must send one request"
    );
    until("the run to read as canceled", || async {
        world.click(&by_id("native-refresh")).await?;
        Ok(world
            .body_text()
            .await?
            .to_lowercase()
            .contains("cancel")
            .then_some(()))
    })
    .await
}

pub async fn read_screens_show_seeded_data(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let run = world.seed("run_id")?;
    let workflow = "e2e-quick";
    let cases = [
        ("/workflows".to_owned(), workflow.to_owned()),
        (format!("/workflows/{workflow}"), workflow.to_owned()),
        (format!("/workflows/{workflow}/runs"), run.clone()),
        (
            format!("/workflows/{workflow}/runs/{run}"),
            "Workflow run".to_owned(),
        ),
        (
            format!("/factories/{project}/settings/mcps"),
            "E2E MCP".to_owned(),
        ),
        (
            format!("/factories/{project}/settings/environments"),
            "e2e-env".to_owned(),
        ),
        (
            format!("/factories/{project}/boards/e2e-flow"),
            "e2e-flow".to_owned(),
        ),
    ];
    for (path, expected) in cases {
        world.goto(&path).await?;
        world.settled().await?;
        until(&format!("{path} to show {expected}"), || async {
            Ok(world.body_text().await?.contains(&expected).then_some(()))
        })
        .await?;
    }
    Ok(())
}
