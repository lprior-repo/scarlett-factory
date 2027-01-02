use super::*;
use anyhow::Context as _;
use reqwest::Method;

#[path = "../ui_support/mod.rs"]
pub mod ui_support;

#[path = "browser/structured.rs"]
mod structured;
#[path = "browser/pause.rs"]
mod pause;

#[path = "browser/harness.rs"]
mod harness;

#[path = "browser/harness_p1.rs"]
mod harness_p1;

use ui_support::Support;

pub(crate) const SECTION: &str = "section[aria-labelledby='native-run-heading']";
async fn inspect_form(browser: &Support, base: &str, runs: &Runs) -> anyhow::Result<()> {
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .fill("#native-project-id", &runs.project.to_string())
        .await?;
    browser
        .fill("#native-run-id", &runs.run.to_string())
        .await?;
    browser
        .click(&format!("{SECTION} button[type=submit]"))
        .await?;
    browser
        .visible_text(&format!("{SECTION} > h3"), &runs.run.to_string())
        .await?;
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "running")
        .await?;
    let link = browser
        .find(&format!("{SECTION} a[href$='/diagram']"))
        .await?;
    let href = browser
        .command(
            Method::GET,
            &format!("/element/{link}/property/href"),
            Value::Null,
        )
        .await?;
    let expected = format!("{base}/api/flow/{}/runs/{}/diagram", runs.project, runs.run);
    anyhow::ensure!(href == expected, "diagram link does not match selected run");
    missing_selection(browser, runs).await?;
    browser
        .click(&format!("{SECTION} a[href$='/diagram']"))
        .await?;
    diagram_tab(browser, &expected, "wait").await
}

async fn execution_selection(
    browser: &Support,
    base: &str,
    project: Uuid,
    run: Uuid,
) -> anyhow::Result<()> {
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .fill("#native-project-id", &project.to_string())
        .await?;
    browser.fill("#native-run-id", &run.to_string()).await?;
    browser
        .click(&format!("{SECTION} button[type=submit]"))
        .await?;
    browser
        .visible_text("label[for='native-execution']", "Execution attempt")
        .await?;
    for (value, execution, present, absent_output) in [
        (None, "1", "current-output", "prior-output"),
        (Some("0"), "0", "prior-output", "current-output"),
        (Some(""), "1", "current-output", "prior-output"),
    ] {
        if let Some(value) = value {
            browser
                .click(&format!("#native-execution option[value='{value}']"))
                .await?;
        }
        absent(browser, "#native-cancel").await?;
        browser
            .visible_text(&format!("{SECTION} dl dd:nth-of-type(4)"), execution)
            .await?;
        browser
            .visible_text(&format!("{SECTION} dl dd:nth-of-type(5)"), "1")
            .await?;
        let outcomes = format!("{SECTION} > section:last-of-type pre");
        browser.visible_text(&outcomes, present).await?;
        let id = browser.find(&outcomes).await?;
        let text = browser
            .command(Method::GET, &format!("/element/{id}/text"), Value::Null)
            .await?;
        anyhow::ensure!(
            text.as_str()
                .is_some_and(|text| !text.contains(absent_output)),
            "outcomes leaked another execution"
        );
        let query = if execution == "0" { "?execution=0" } else { "" };
        let expected = format!("{base}/api/flow/{project}/runs/{run}/diagram{query}");
        let link = browser
            .find(&format!("{SECTION} a[target='_blank']"))
            .await?;
        let href = browser
            .command(
                Method::GET,
                &format!("/element/{link}/property/href"),
                Value::Null,
            )
            .await?;
        anyhow::ensure!(
            href == expected,
            "diagram link does not match selected execution"
        );
        let select = browser.find("#native-execution").await?;
        let selected = browser
            .command(
                Method::GET,
                &format!("/element/{select}/property/value"),
                Value::Null,
            )
            .await?;
        anyhow::ensure!(
            selected == value.map_or("", |value| value),
            "execution selector does not match loaded report: {selected}"
        );
        if execution == "0" {
            let original = browser.command(Method::GET, "/window", Value::Null).await?;
            browser
                .click(&format!("{SECTION} a[target='_blank']"))
                .await?;
            diagram_tab(browser, &expected, "first").await?;
            browser.click("article details summary").await?;
            browser
                .visible_text("pre[aria-label='Node output']", "prior-output")
                .await?;
            browser
                .command(Method::DELETE, "/window", Value::Null)
                .await?;
            browser
                .command(Method::POST, "/window", json!({"handle": original}))
                .await?;
        }
    }
    Ok(())
}

async fn absent(browser: &Support, css: &str) -> anyhow::Result<()> {
    let elements = browser
        .command(
            Method::POST,
            "/elements",
            json!({"using": "css selector", "value": css}),
        )
        .await?;
    anyhow::ensure!(
        elements.as_array().is_some_and(Vec::is_empty),
        "unexpected element: {css}"
    );
    Ok(())
}

async fn missing_selection(browser: &Support, runs: &Runs) -> anyhow::Result<()> {
    let missing = Uuid::new_v4().to_string();
    browser.fill("#native-run-id", &missing).await?;
    browser
        .click(&format!("{SECTION} button[type=submit]"))
        .await?;
    browser
        .visible_text(
            &format!("{SECTION} [role=alert]"),
            "Could not load this native run",
        )
        .await?;
    browser
        .visible_text(&format!("{SECTION} > h3"), &missing)
        .await?;
    absent(browser, &format!("{SECTION} dl")).await?;
    absent(browser, &format!("{SECTION} a[href$='/diagram']")).await?;
    browser
        .fill("#native-run-id", &runs.run.to_string())
        .await?;
    browser
        .click(&format!("{SECTION} button[type=submit]"))
        .await?;
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "running")
        .await?;
    absent(browser, &format!("{SECTION} [role=alert]")).await?;
    Ok(())
}

async fn diagram_tab(browser: &Support, expected: &str, node: &str) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let handles = loop {
        let value = browser
            .command(Method::GET, "/window/handles", Value::Null)
            .await?;
        let handles = value
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("missing window handles"))?;
        if handles.len() == 2 {
            break handles.to_vec();
        }
        anyhow::ensure!(Instant::now() < deadline, "diagram tab did not open");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    for handle in handles {
        browser
            .command(Method::POST, "/window", json!({"handle": handle}))
            .await?;
        if browser.command(Method::GET, "/url", Value::Null).await? == expected {
            browser.visible_text("svg", node).await?;
            return Ok(());
        }
    }
    anyhow::bail!("diagram URL not found in browser windows")
}

async fn discover_and_cancel(
    browser: &Support,
    base: &str,
    pool: &PgPool,
    runs: &Runs,
) -> anyhow::Result<()> {
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .click(&format!(
            "#native-project-picker option[value='{}']",
            runs.project
        ))
        .await?;
    browser
        .visible_text("#native-run-table", &runs.run.to_string())
        .await?;
    browser
        .click("#native-run-status option[value='running']")
        .await?;
    browser
        .click(&format!("button[data-native-run='{}']", runs.run))
        .await?;
    browser
        .visible_text(&format!("{SECTION} > h3"), &runs.run.to_string())
        .await?;
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "running")
        .await?;
    let before = super::discovery::effects(pool, runs.run).await?;
    browser.click("#native-cancel").await?;
    browser
        .find("[role='group'][aria-label='Confirm root cancellation']")
        .await?;
    browser.click("#native-cancel-dismiss").await?;
    absent(browser, "#native-cancel-confirm").await?;
    assert_eq!(super::discovery::effects(pool, runs.run).await?, before);
    browser.click("#native-cancel").await?;
    browser.click("#native-cancel-confirm").await?;
    browser
        .visible_text("#native-cancel-status", "queued")
        .await?;
    let queued = super::discovery::effects(pool, runs.run).await?;
    assert_eq!(
        queued["inbox"].as_i64(),
        before["inbox"].as_i64().map(|count| count + 1)
    );
    super::discovery::finish_cancel(pool, runs.run).await?;
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .click(&format!(
            "#native-project-picker option[value='{}']",
            runs.project
        ))
        .await?;
    browser
        .click("#native-run-status option[value='cancelled']")
        .await?;
    browser
        .click(&format!("button[data-native-run='{}']", runs.run))
        .await?;
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "cancelled")
        .await?;
    absent(browser, "#native-cancel").await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn native_flow_browser_form_and_diagram() -> anyhow::Result<()> {
    let browser = ui_support::Support::start().await?;
    browser.allow_failed_request_with_status("/api/flow/", 404);
    let base = browser.base().to_owned();
    let pool = PgPool::connect(browser.database_url()).await?;
    let runs = seed(&pool).await?;
    let restarted = restarted_run(&pool, runs.project).await?;
    let result = async {
        execution_selection(&browser, &base, runs.project, restarted)
            .await
            .context("journey: execution selection")?;
        discover_and_cancel(&browser, &base, &pool, &runs)
            .await
            .context("journey: discovery and cancellation")?;
        let fresh = seed(&pool).await?;
        inspect_form(&browser, &base, &fresh)
            .await
            .context("journey: manual inspection and diagram")?;
        browser
            .assert_no_browser_exceptions()
            .await
            .context("journey: console observation")
    }
    .await;
    let closed = browser.finish(result.is_err()).await;
    pool.close().await;
    result?;
    closed?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn keyboard_only_narrow_viewport_inspects_native_run() -> anyhow::Result<()> {
    let browser = ui_support::Support::with_viewport(375, 667).await?;
    let base = browser.base().to_owned();
    let db_url = browser.database_url().to_owned();
    let pool = PgPool::connect(&db_url).await?;
    let runs = seed(&pool).await?;
    let outcome = async {
        browser.go(&format!("{base}/dioxus/workflows")).await?;
        browser.press_until("Tab", "#native-project-id").await?;
        browser.type_text(&runs.project.to_string()).await?;
        browser.press_until("Tab", "#native-run-id").await?;
        browser.type_text("invalid").await?;
        browser
            .press_until("Tab", &format!("{SECTION} button[type=submit]"))
            .await?;
        browser.press_key("Enter").await?;
        browser.visible_text("#native-inspect-error", "Enter a run UUID").await?;
        let accessibility = browser.command(Method::POST, "/goog/cdp/execute", json!({"cmd": "Accessibility.getFullAXTree", "params": {}})).await?;
        let nodes = accessibility["nodes"].as_array().ok_or_else(|| anyhow::anyhow!("accessibility tree missing"))?;
        anyhow::ensure!(nodes.len() <= 20_000, "accessibility tree exceeds bound");
        anyhow::ensure!(nodes.iter().any(|node| node["ignored"] == false && node["role"]["value"] == "textbox" && node["name"]["value"] == "Run UUID" && node["description"]["value"].as_str().is_some_and(|value| value.contains("Enter a run UUID"))), "accessible run field lacks validation description");
        browser.fill("#native-run-id", &runs.run.to_string()).await?;
        absent(&browser, "#native-inspect-error").await?;
        browser.click(&format!("{SECTION} button[type=submit]")).await?;
        browser
            .visible_text(&format!("{SECTION} > h3"), &runs.run.to_string())
            .await?;
        browser
            .visible_text(&format!("{SECTION} dl dd:first-of-type"), "running")
            .await?;
        browser.press_until("Tab", "#native-refresh").await?;
        browser.press_key("Enter").await?;
        browser
            .visible_text(&format!("{SECTION} dl dd:first-of-type"), "running")
            .await?;
        browser.set_viewport(375, 667).await?;
        let width = browser.evaluate("window.innerWidth").await?;
        assert_eq!(width, 375);
        if let Some(directory) = std::env::var_os("SCARLETT_UI_EVIDENCE_SHOTS") {
            browser
                .screenshot(std::path::Path::new(&directory), "keyboard-narrow-workflows")
                .await?;
        }
        browser.assert_no_browser_exceptions().await
    }
    .await;
    let closed = browser.finish(outcome.is_err()).await;
    pool.close().await;
    outcome?;
    closed?;
    Ok(())
}
