use super::*;
use tokio_util::sync::CancellationToken;

#[path = "lost_response.rs"]
mod lost_response;

#[derive(Clone, Copy)]
enum Delivery {
    Normal,
    LoseFirstResponse,
}

async fn project(pool: &PgPool) -> anyhow::Result<Uuid> {
    owner::install(pool).await?;
    let project = Uuid::new_v4();
    sqlx::query("INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1, 'local', 'local', 'UI admission fixture', now(), now())")
        .bind(project).execute(pool).await?;
    Ok(project)
}

async fn runs(pool: &PgPool) -> anyhow::Result<Vec<Uuid>> {
    Ok(
        sqlx::query_scalar("SELECT run_id FROM flow.run ORDER BY run_id")
            .fetch_all(pool)
            .await?,
    )
}

async fn admission(
    browser: &Support,
    base: &str,
    pool: &PgPool,
    project: Uuid,
    delivery: Delivery,
) -> anyhow::Result<Uuid> {
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .fill("#native-project-id", &project.to_string())
        .await?;
    browser.click("#native-yaml-editor > summary").await?;
    let source = browser.find("#native-yaml-source").await?;
    assert_eq!(
        browser.element_property(&source, "value").await?,
        SOURCE
    );
    browser.click("#native-yaml-preview").await?;
    preview::preview_graph(browser).await?;
    assert!(runs(pool).await?.is_empty());
    browser.click("#native-start").await?;
    browser
        .click("#native-start-dismiss")
        .await
        .context("admission: dismiss start confirmation")?;
    absent(browser, "#native-start-confirm").await?;
    assert!(runs(pool).await?.is_empty());
    browser.click("#native-start").await?;
    match delivery {
        Delivery::Normal => browser
            .click("#native-start-confirm")
            .await
            .context("admission: confirm start")?,
        Delivery::LoseFirstResponse => {
            lost_response::confirm_and_retry(browser, base, pool, project).await?;
        }
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let run = loop {
        let admitted = runs(pool).await?;
        anyhow::ensure!(admitted.len() <= 1, "UI admitted duplicate runs");
        if let Some(run) = admitted.first() {
            break *run;
        }
        anyhow::ensure!(Instant::now() < deadline, "UI did not commit a run");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    browser
        .visible_text("#native-start-status", &run.to_string())
        .await?;
    browser
        .visible_text(&format!("{SECTION} > h3"), &run.to_string())
        .await?;
    Ok(run)
}

async fn completion(pool: &PgPool, project: Uuid, run: Uuid) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        let report = owner::inspect(pool, &project.to_string(), run).await?;
        if report["status"] == "success" {
            return assert_report(&report, project, run);
        }
        anyhow::ensure!(report["status"] == "running", "admitted run failed");
        anyhow::ensure!(
            Instant::now() < deadline,
            "production owner did not complete admitted run"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn ready_again(browser: &Support) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let start = browser.find("#native-start").await?;
        let enabled = browser.enabled(&start).await?;
        let status = browser.find("#native-start-status").await?;
        let text = browser.text(&status).await?;
        if enabled == true && text.trim().is_empty() {
            absent(browser, "#native-start-confirm").await?;
            absent(browser, "#native-new-calculation").await?;
            return Ok(());
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "new calculation did not return to ready state"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn prepare_without_admission(
    browser: &Support,
    pool: &PgPool,
    run: Uuid,
) -> anyhow::Result<()> {
    let before = committed(pool, run).await?;
    assert_eq!(runs(pool).await?, vec![run]);
    browser
        .click("#native-new-calculation")
        .await
        .context("admission inspector: prepare new calculation")?;
    ready_again(browser).await?;
    assert_eq!(runs(pool).await?, vec![run]);
    assert_eq!(committed(pool, run).await?, before);
    browser.click("#native-start").await?;
    browser
        .visible_text("#native-start-confirm", "Confirm start")
        .await?;
    assert_eq!(runs(pool).await?, vec![run]);
    assert_eq!(committed(pool, run).await?, before);
    browser
        .click("#native-start-dismiss")
        .await
        .context("admission inspector: dismiss new calculation approval")?;
    ready_again(browser).await?;
    assert_eq!(runs(pool).await?, vec![run]);
    assert_eq!(committed(pool, run).await?, before);
    Ok(())
}

async fn completed_inspector(
    browser: &Support,
    base: &str,
    pool: &PgPool,
    project: Uuid,
    run: Uuid,
) -> anyhow::Result<()> {
    browser
        .visible_text("#native-refresh", "Refresh native run")
        .await?;
    browser
        .click("#native-refresh")
        .await
        .context("admission inspector: click refresh")?;
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "success")
        .await?;
    let output = format!("{SECTION} > section:first-of-type pre");
    browser.visible_text(&output, "42").await?;
    let output = browser.find(&output).await?;
    assert_eq!(
        browser.text(&output).await?.trim(),
        "42"
    );
    prepare_without_admission(browser, pool, run)
        .await
        .context("admission inspector: reset without starting another run")?;
    browser
        .click(&format!("{SECTION} a[href$='/diagram']"))
        .await
        .context("admission inspector: click diagram link")?;
    diagram_tab(
        browser,
        &format!("{base}/api/flow/{project}/runs/{run}/diagram"),
        "combine",
    )
    .await
    .context("admission inspector: locate and switch diagram tab")?;
    let nodes = graph_nodes(browser)
        .await
        .context("admission inspector: visible SVG nodes")?;
    graph_edges(browser, &nodes)
        .await
        .context("admission inspector: visible SVG edges")?;
    combine_output(browser, &nodes)
        .await
        .context("admission inspector: combine interaction")?;
    Ok(())
}

async fn journey(
    browser: &Support,
    client: &reqwest::Client,
    base: &str,
    pool: &PgPool,
    project: Uuid,
    delivery: Delivery,
) -> anyhow::Result<()> {
    let run = admission(browser, base, pool, project, delivery)
        .await
        .context("UI journey: admission")?;
    completion(pool, project, run)
        .await
        .context("UI journey: production owner completion")?;
    let before = committed(pool, run).await?;
    completed_inspector(browser, base, pool, project, run)
        .await
        .context("UI journey: completed inspector")?;
    let report = execution_report(client, base, &format!("/api/flow/{project}/runs/{run}")).await?;
    assert_report(&report, project, run)?;
    assert_eq!(runs(pool).await?, vec![run]);
    assert_eq!(committed(pool, run).await?, before);
    browser.assert_no_browser_exceptions().await?;
    Ok(())
}

async fn serve_journey(
    browser: &Support,
    client: &reqwest::Client,
    base: &str,
    pool: &PgPool,
    project: Uuid,
    delivery: Delivery,
) -> anyhow::Result<()> {
    let shutdown = CancellationToken::new();
    let mut driver = owner::Owner::new(
        pool.to_owned(),
        "ui-admission-owner".to_owned(),
        "ui-admission-machine".to_owned(),
        owner::StandardPolicy::default(),
    );
    let owner = tokio::time::timeout(Duration::from_secs(150), driver.run(shutdown.child_token()));
    let checks = async {
        let result = tokio::time::timeout(
            Duration::from_secs(120),
            journey(browser, client, base, pool, project, delivery),
        )
        .await;
        shutdown.cancel();
        result
    };
    let (served, checked) = tokio::join!(owner, checks);
    checked.context("UI journey exceeded deadline")??;
    served
        .context("production owner shutdown exceeded deadline")?
        .context("production owner service failed")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn native_yaml_ui_admission_and_production_owner() -> anyhow::Result<()> {
    run_fixture(Delivery::Normal).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn native_yaml_ui_lost_response_retries_same_request() -> anyhow::Result<()> {
    run_fixture(Delivery::LoseFirstResponse).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn native_yaml_ui_dynamic_lost_response_retry_creates_single_run() -> anyhow::Result<()> {
    run_lost_response_admission_fixture().await
}

async fn run_lost_response_admission_fixture() -> anyhow::Result<()> {
    let browser = ui_support::Support::start().await?;
    browser.allow_failed_request_with_status("/api/flow/", 500);
    let base = browser.base().to_owned();
    let db_url = browser.database_url().to_owned();
    let pool = PgPool::connect(&db_url).await?;
    let project = project(&pool).await?;
    let result = async {
        let run = admission(&browser, &base, &pool, project, Delivery::LoseFirstResponse)
            .await
            .context("dynamic lost-response retry: admission")?;
        // The first response was lost after commit; the retry must
        // recover the same run, not create a second one.
        assert_eq!(runs(&pool).await?, vec![run]);
        let before = committed(&pool, run).await?;
        assert_eq!(runs(&pool).await?, vec![run]);
        assert_eq!(committed(&pool, run).await?, before);
        browser.assert_no_browser_exceptions().await?;
        anyhow::Ok(())
    }
    .await;
    let closed = browser.finish(result.is_err()).await;
    pool.close().await;
    result?;
    closed?;
    Ok(())
}

async fn run_fixture(delivery: Delivery) -> anyhow::Result<()> {
    let browser = ui_support::Support::start().await?;
    if matches!(delivery, Delivery::LoseFirstResponse) {
        browser.allow_failed_request_with_status("/api/flow/", 500);
    }
    let base = browser.base().to_owned();
    let db_url = browser.database_url().to_owned();
    let pool = PgPool::connect(&db_url).await?;
    let project = project(&pool).await?;
    let client = browser.client();
    let result = serve_journey(&browser, &client, &base, &pool, project, delivery).await;
    let closed = browser.finish(result.is_err()).await;
    pool.close().await;
    result?;
    closed?;
    Ok(())
}
