use crate::kit::{button, until, World};

pub async fn verification_review_runs_and_state_survives_reload(
    world: &World,
) -> anyhow::Result<()> {
    let project = world.project;
    world
        .goto(&format!("/factories/{project}/settings/verification"))
        .await?;
    world.settled().await?;
    world.wait_text("Factory verification").await?;
    until("the status to load", || async {
        let text = world.body_text().await?;
        Ok((!text.contains("Loading verification status")).then_some(()))
    })
    .await?;
    let (status, state) = world
        .api("GET", Some(project), "/web/verification", None)
        .await?;
    anyhow::ensure!(status == 200, "status answered {status}: {state}");
    if state["enabled"] == false {
        world.wait_text("Verification is disabled.").await?;
        let disabled = world
            .attribute(&button("Run verification review"), "disabled")
            .await?;
        anyhow::ensure!(disabled.is_some(), "the review button must be disabled");
        return Ok(());
    }
    let mark = world.mark().await?;
    world.click(&button("Run verification review")).await?;
    until("the review request", || async {
        Ok((world.sent(mark, "POST", "/web/verification/review").await? == 1).then_some(()))
    })
    .await?;
    until("the review to settle", || async {
        let text = world.body_text().await?;
        Ok((!text.contains("Review in progress")
            && !text.contains("A verification review is running"))
        .then_some(()))
    })
    .await?;
    let (_, after) = world
        .api("GET", Some(project), "/web/verification", None)
        .await?;
    world.reload().await?;
    world.settled().await?;
    if after["certificate"].is_null() {
        anyhow::ensure!(
            after["error"].is_string(),
            "a settled review must leave a certificate or an error: {after}"
        );
    } else {
        world.wait_text("reviewers approved").await?;
    }
    Ok(())
}
