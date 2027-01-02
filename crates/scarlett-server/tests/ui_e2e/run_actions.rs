use serde_json::json;

use crate::kit::{button, until, World};

const SOURCE: &str = "version: scarlett/v1\nname: e2e-slow\nwhen:\n  manual: {}\nsteps:\n  - id: seed\n    set:\n      output: answer\n      value: \"1\"\n  - id: slow\n    needs: [seed]\n    run: sleep 120\n  - id: done\n    needs: [slow]\n    finish:\n      result: answer\n";

fn titled(title: &str) -> String {
    format!("//h1[normalize-space(.)='{title}']")
}

pub async fn create_run(world: &World) -> anyhow::Result<String> {
    let body = json!({
        "version": 1,
        "cwd": "/work",
        "target": {"path": "e2e.yaml"},
        "workflows": {"e2e.yaml": {"source": SOURCE, "files": {}}}
    });
    let (status, reply) = world
        .api("POST", Some(world.project), "/api/v1/runs", Some(&body))
        .await?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "create run answered {status}: {reply}"
    );
    reply["id"]
        .as_str()
        .or_else(|| reply["run_id"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("create run returned no id: {reply}"))
}

pub async fn open(world: &World, run: &str) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/runs/{run}"))
        .await?;
    world.settled().await?;
    world.find("//*[@role='group' and @aria-label='Run actions']").await?;
    world.find(&format!("//p[@class='runs-run-id' and normalize-space(.)='{run}']")).await?;
    Ok(())
}

pub async fn run_title_archive_and_delete(world: &World) -> anyhow::Result<()> {
    let run = create_run(world).await?;
    open(world, &run).await?;
    world.click(&button("Edit run title")).await?;
    world
        .fill("//*[@id='s4-run-title']", "E2E renamed run")
        .await?;
    let mark = world.mark().await?;
    world
        .click("//button[@type='submit' and normalize-space(.)='Save']")
        .await?;
    world.wait_text("E2E renamed run").await?;
    anyhow::ensure!(
        world.sent(mark, "PATCH", "/api/v1/runs/").await? == 1,
        "renaming must send one request"
    );
    world.reload().await?;
    world.settled().await?;
    world.find(&titled("E2E renamed run")).await?;

    world.find(&button("Cancel")).await?;
    let mark = world.mark().await?;
    world.click(&button("Cancel")).await?;
    until("the cancel request", || async {
        Ok((world.sent(mark, "POST", "/cancel").await? == 1).then_some(()))
    })
    .await?;
    until("the canceled run to offer Archive", || async {
        world.reload().await?;
        world.settled().await?;
        Ok((world.count(&button("Archive")).await? == 1).then_some(()))
    })
    .await?;
    world.click(&button("Archive")).await?;
    world.wait_text("Run archived.").await?;
    world.reload().await?;
    world.settled().await?;
    world.find(&button("Unarchive")).await?;
    world.click(&button("Unarchive")).await?;
    world.wait_text("Run restored.").await?;
    world.click(&button("Archive")).await?;
    world.wait_text("Run archived.").await?;

    world.click(&button("Delete")).await?;
    world.wait_text("Delete this run?").await?;
    world.click(&button("Keep run")).await?;
    world.wait_no_text("Delete this run?").await?;
    world.click(&button("Delete")).await?;
    world.click(&button("Delete run")).await?;
    until("the page to leave the deleted run", || async {
        Ok((!world.path().await?.contains(&run)).then_some(()))
    })
    .await?;
    let (status, _) = world
        .api(
            "GET",
            Some(world.project),
            &format!("/api/v1/runs/{run}"),
            None,
        )
        .await?;
    anyhow::ensure!(status == 404, "a deleted run must answer 404, got {status}");
    Ok(())
}

pub async fn unsupported_workflow_version_is_refused(world: &World) -> anyhow::Result<()> {
    let body = json!({
        "version": 1,
        "cwd": "/work",
        "target": {"path": "e2e.yaml"},
        "workflows": {"e2e.yaml": {"source": SOURCE.replace("scarlett/v1", "scarlett/v0"), "files": {}}}
    });
    let (status, reply) = world
        .api("POST", Some(world.project), "/api/v1/validate", Some(&body))
        .await?;
    anyhow::ensure!(status == 422, "unsupported workflow version must answer 422, got {status}: {reply}");
    anyhow::ensure!(
        reply.to_string().contains("Workflow source must be Scarlett YAML"),
        "the refusal must name Workflow source must be Scarlett YAML: {reply}"
    );
    Ok(())
}
