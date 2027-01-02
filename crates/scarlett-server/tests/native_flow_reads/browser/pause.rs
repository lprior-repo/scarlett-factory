use super::*;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated UI bundle, browser driver and PostgreSQL"]
async fn pause_reload_resume_and_cancel_after_server_restart() -> anyhow::Result<()> {
    let mut browser = Support::start().await?;
    let pool = PgPool::connect(browser.database_url()).await?;
    let runs = seed(&pool).await?;
    let project = runs.project.to_string();
    let result = async {
        inspect_form_without_diagram(&browser, &runs).await?;
        browser.visible_text("#native-dispatch-control", "Pause workflow dispatch").await?;
        browser.click("#native-dispatch-control").await?;
        browser.visible_text("#native-dispatch-control", "Resume workflow dispatch").await?;
        let before = owner::inspect(&pool, &project, runs.run).await?;
        assert_eq!(before["paused"], true);
        browser.restart_server().await?;
        inspect_form_without_diagram(&browser, &runs).await?;
        browser.visible_text("#native-dispatch-control", "Resume workflow dispatch").await?;
        let after = owner::inspect(&pool, &project, runs.run).await?;
        assert_eq!(after["paused"], true);
        assert_eq!(after["execution"], before["execution"]);
        assert_eq!(after["outcomes"], before["outcomes"]);
        browser.click("#native-dispatch-control").await?;
        browser.visible_text("#native-dispatch-control", "Pause workflow dispatch").await?;
        assert_eq!(owner::inspect(&pool, &project, runs.run).await?["paused"], false);
        browser.click("#native-cancel").await?;
        browser.click("#native-cancel-confirm").await?;
        browser.visible_text("#native-cancel-status", "queued").await?;
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                if owner::inspect(&pool, &project, runs.run).await?["status"] == "cancelled" {
                    return Ok::<(), sqlx::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await??;
        browser.click("#native-refresh").await?;
        browser.visible_text(&format!("{SECTION} dl dd:first-of-type"), "cancelled").await?;
        absent(&browser, "#native-dispatch-control").await?;
        Ok::<(), anyhow::Error>(())
    }.await;
    let closed = browser.finish(result.is_err()).await;
    pool.close().await;
    result?;
    closed
}

async fn inspect_form_without_diagram(browser: &Support, runs: &Runs) -> anyhow::Result<()> {
    browser.go(&format!("{}/dioxus/workflows", browser.base())).await?;
    browser.fill("#native-project-id", &runs.project.to_string()).await?;
    browser.fill("#native-run-id", &runs.run.to_string()).await?;
    browser.click(&format!("{SECTION} button[type=submit]")).await?;
    browser.visible_text(&format!("{SECTION} > h3"), &runs.run.to_string()).await?;
    Ok(())
}
