use crate::kit::{button, until, World};
use crate::run_actions::{create_run, open};

const SLOW_STEP: &str = "sleep 120";

async fn show(world: &World, path: &str, expected: &[&str]) -> anyhow::Result<()> {
    world.goto(path).await?;
    world.settled().await?;
    for text in expected {
        world.wait_text(text).await?;
    }
    Ok(())
}

pub async fn run_screens_show_the_created_run(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let run = create_run(world).await?;
    open(world, &run).await?;
    world.wait_text(&run).await?;
    let base = format!("/factories/{project}/runs/{run}");
    let run_api = format!("/factories/{project}/flow/runs");
    show(world, &run_api, &["Runs", &run]).await?;
    show(world, &format!("{run_api}/{run}"), &[&run, "Overview"]).await?;
    show(world, &format!("{run_api}/{run}/stages"), &["Stages", "slow"]).await?;
    show(world, &format!("{run_api}/{run}/children"), &["Children"]).await?;
    show(world, &format!("{run_api}/{run}/usage"), &["Usage"]).await?;
    show(world, &format!("{base}/files"), &["Files Changed"]).await?;
    show(world, &format!("{base}/artifacts"), &["Artifacts"]).await?;
    show(world, &format!("{base}/logs"), &["Run Logs"]).await?;
    show(world, &format!("{base}/events"), &["Run Events"]).await?;
    show(
        world,
        &format!("{base}/source"),
        &["Graph Source", SLOW_STEP],
    )
    .await?;
    show(world, &format!("{base}/settings"), &["Run Settings"]).await?;
    let (status, events) = world
        .api(
            "GET",
            Some(project),
            &format!("/api/v1/runs/{run}/events"),
            None,
        )
        .await?;
    anyhow::ensure!(status == 200, "events answered {status}: {events}");
    let (status, usage) = world
        .api(
            "GET",
            Some(project),
            &format!("/api/v1/runs/{run}/usage"),
            None,
        )
        .await?;
    anyhow::ensure!(status == 200, "usage answered {status}: {usage}");
    Ok(())
}

pub async fn canceled_run_is_retried(world: &World) -> anyhow::Result<()> {
    let project = world.project;
    let run = create_run(world).await?;
    open(world, &run).await?;
    let mark = world.mark().await?;
    world.click(&button("Cancel")).await?;
    until("the cancel request", || async {
        Ok((world.sent(mark, "POST", "/cancel").await? == 1).then_some(()))
    })
    .await?;
    until("the canceled run to offer Retry", || async {
        world.reload().await?;
        world.settled().await?;
        Ok((world.count(&button("Retry")).await? == 1).then_some(()))
    })
    .await?;
    let mark = world.mark().await?;
    world.click(&button("Retry")).await?;
    world.wait_text("Retry run created.").await?;
    anyhow::ensure!(
        world.sent(mark, "POST", "/api/v1/runs").await? >= 1,
        "retry must send a request"
    );
    world.reload().await?;
    world.settled().await?;
    let (status, list) = world
        .api("GET", Some(project), "/api/v1/runs", None)
        .await?;
    anyhow::ensure!(status == 200, "list answered {status}: {list}");
    let count = list["data"]
        .as_array()
        .or_else(|| list.as_array())
        .map_or(0, Vec::len);
    anyhow::ensure!(
        count >= 2,
        "the retried run must be saved beside the first: {list}"
    );
    Ok(())
}
