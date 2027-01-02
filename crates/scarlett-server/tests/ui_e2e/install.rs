use crate::kit::{button, until, World, INSTALL_TOKEN};

fn by_id(id: &str) -> String {
    format!("//*[@id='{id}']")
}

async fn step(world: &World, testid: &str) -> anyhow::Result<()> {
    world.find(&format!("//*[@data-testid='{testid}']")).await?;
    Ok(())
}

pub async fn install_wizard_runs_to_completion(world: &World) -> anyhow::Result<()> {
    run_wizard(world, "E2E Alpha").await
}

pub async fn install_on_an_empty_database_creates_default(world: &World) -> anyhow::Result<()> {
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_projects")
        .fetch_one(&world.pool)
        .await?;
    anyhow::ensure!(
        rows == 0,
        "the database must start with no projects, has {rows}"
    );
    run_wizard(world, "Default").await
}

async fn run_wizard(world: &World, first_project: &str) -> anyhow::Result<()> {
    world
        .goto(&format!("/install/welcome?token={INSTALL_TOKEN}"))
        .await?;
    world.settled().await?;
    world.click("//a[normalize-space(.)='Start setup']").await?;
    until("the server step", || async {
        Ok(world
            .path()
            .await?
            .contains("/install/server")
            .then_some(()))
    })
    .await?;
    step(world, "install-server").await?;
    let base = world.ui.base().to_owned();
    world.fill(&by_id("canonical_url"), &base).await?;
    let mark = world.mark().await?;
    world.click(&button("Continue")).await?;
    until("the object store step", || async {
        Ok(world
            .path()
            .await?
            .contains("/install/object-store")
            .then_some(()))
    })
    .await?;
    anyhow::ensure!(
        world.sent(mark, "PUT", "/install/server").await? == 1,
        "saving the server step must send one request"
    );
    world.click(&button("Continue")).await?;
    until("the sandbox step", || async {
        Ok(world
            .path()
            .await?
            .contains("/install/sandbox")
            .then_some(()))
    })
    .await?;
    world.click(&button("Continue")).await?;
    until("the llm step", || async {
        Ok(world.path().await?.contains("/install/llm").then_some(()))
    })
    .await?;
    world.fill(&by_id("openai"), "sk-e2e-fake-key").await?;
    world.click(&button("Continue")).await?;
    until("the github step", || async {
        Ok(world
            .path()
            .await?
            .contains("/install/github")
            .then_some(()))
    })
    .await?;
    world
        .fill(&by_id("github_token"), "ghp_e2e_fake_token")
        .await?;
    world.click(&button("Continue")).await?;
    until("the review step", || async {
        Ok(world
            .path()
            .await?
            .contains("/install/review")
            .then_some(()))
    })
    .await?;
    world.wait_text("octocat").await?;
    anyhow::ensure!(
        !world.body_text().await?.contains("sk-e2e-fake-key"),
        "the review must not show the saved key"
    );
    world.reload().await?;
    world.settled().await?;
    world.wait_text("Review and install").await?;
    world.click(&button("Install")).await?;
    world.find("//*[@data-testid='install-finishing']").await?;
    world.wait_text("Finishing up").await?;
    world
        .wait_text("Waiting for the server to restart into normal mode.")
        .await?;
    until(
        "the server to come back and the page to leave the installer",
        || async { Ok((!world.path().await?.starts_with("/install")).then_some(())) },
    )
    .await?;
    let finished = world
        .ui
        .evaluate("window.sessionStorage.getItem('__finish') || ''")
        .await?;
    let finished: serde_json::Value = serde_json::from_str(finished.as_str().unwrap_or_default())?;
    let token = finished["dev_token"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("finish returned no dev_token: {finished}"))?;
    let script = format!(
        "fetch('/auth/login/dev-token', {{method: 'POST', headers: {{'content-type': 'application/json'}}, body: JSON.stringify({{token: {}}})}}).then(r => r.status)",
        serde_json::json!(token)
    );
    let login = world.ui.evaluate_async(&script).await?;
    anyhow::ensure!(login == 200, "dev-token sign-in answered {login}");
    world.goto("/").await?;
    world.settled().await?;
    world.wait_text(first_project).await
}

pub async fn install_refuses_a_wrong_token(world: &World) -> anyhow::Result<()> {
    let (status, _) = world
        .api("GET", None, "/install/session?token=wrong", None)
        .await?;
    anyhow::ensure!(
        status == 401,
        "a wrong install token must answer 401, got {status}"
    );
    let (status, body) = world
        .api(
            "GET",
            None,
            &format!("/install/session?token={INSTALL_TOKEN}"),
            None,
        )
        .await?;
    anyhow::ensure!(
        status == 200,
        "the right token must answer 200, got {status}: {body}"
    );
    Ok(())
}

pub async fn first_factory_connections_redirects(world: &World) -> anyhow::Result<()> {
    world.goto("/settings/connections").await?;
    until("the connections settings", || async {
        let path = world.path().await?;
        Ok(
            (path.starts_with("/factories/") && path.ends_with("/settings/connections"))
                .then_some(()),
        )
    })
    .await?;
    world.settled().await?;
    world.wait_text("Connections").await
}
