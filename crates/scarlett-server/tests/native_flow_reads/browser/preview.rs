use super::*;

async fn run_count(pool: &PgPool) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM flow.run")
        .fetch_one(pool)
        .await?)
}

async fn cleared(browser: &Browser<'_>, selector: &str) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let elements = browser
            .command(
                Method::POST,
                "/elements",
                json!({"using": "css selector", "value": selector}),
            )
            .await?;
        if elements.as_array().is_some_and(Vec::is_empty) {
            return Ok(());
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "stale YAML preview element remained: {selector}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

pub(super) async fn preview_graph(browser: &Browser<'_>) -> anyhow::Result<()> {
    let frame = browser.find("iframe#native-yaml-diagram").await?;
    let sandbox = browser
        .command(
            Method::GET,
            &format!("/element/{frame}/attribute/sandbox"),
            Value::Null,
        )
        .await?;
    assert_eq!(sandbox, "");
    let document = browser
        .command(
            Method::GET,
            &format!("/element/{frame}/property/srcdoc"),
            Value::Null,
        )
        .await?;
    let document = document
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("preview srcdoc missing"))?;
    assert!(document.contains("<svg"));
    for name in ["seed", "split", "double", "delta", "combine", "done"] {
        assert!(
            document.contains(&format!("<title>{name}</title>")),
            "missing preview node {name}"
        );
    }
    assert_eq!(document.matches("class=edge ").count(), 6);
    browser
        .command(
            Method::POST,
            "/frame",
            json!({"id": {"element-6066-11e4-a52e-4f735466cecf": frame}}),
        )
        .await?;
    let result = async {
        let nodes = graph_nodes(browser).await?;
        graph_edges(browser, &nodes).await
    }
    .await;
    let restored = browser
        .command(Method::POST, "/frame", json!({"id": null}))
        .await;
    result?;
    restored?;
    Ok(())
}

pub(super) async fn inspect(
    browser: &Browser<'_>,
    base: &str,
    pool: &PgPool,
    project: Uuid,
) -> anyhow::Result<()> {
    let before = run_count(pool).await?;
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .fill("#native-project-id", &project.to_string())
        .await?;
    browser.click("#native-yaml-editor > summary").await?;
    let source = browser.find("#native-yaml-source").await?;
    let value = browser
        .command(
            Method::GET,
            &format!("/element/{source}/property/value"),
            Value::Null,
        )
        .await?;
    assert_eq!(value, SOURCE);
    browser.click("#native-yaml-preview").await?;
    preview_graph(browser).await?;
    cdp::capture(
        browser,
        "preview",
        "#native-yaml-diagram",
        "Native workflow run",
    )
    .await?;
    assert_eq!(run_count(pool).await?, before);
    for (invalid, expected) in [
        ("steps: [", "YAML preview failed"),
        (crate::preview::UNKNOWN_KEY, "line 2, column "),
    ] {
        browser.fill("#native-yaml-source", invalid).await?;
        cleared(browser, "#native-yaml-diagram").await?;
        cleared(browser, "#native-yaml-error").await?;
        browser.click("#native-yaml-preview").await?;
        browser.visible_text("#native-yaml-error", expected).await?;
        let error = browser.find("#native-yaml-error").await?;
        let message = browser
            .command(Method::GET, &format!("/element/{error}/text"), Value::Null)
            .await?;
        assert!(!message.to_string().contains("private_"));
        cleared(browser, "#native-yaml-diagram").await?;
        assert_eq!(run_count(pool).await?, before);
    }
    browser.fill("#native-yaml-source", SOURCE).await?;
    cleared(browser, "#native-yaml-error").await?;
    browser.click("#native-yaml-preview").await?;
    preview_graph(browser).await?;
    assert_eq!(run_count(pool).await?, before);
    Ok(())
}

pub(super) async fn inspect_error_recovery(
    browser: &Browser<'_>,
    base: &str,
    pool: &PgPool,
    project: Uuid,
) -> anyhow::Result<()> {
    let before = run_count(pool).await?;
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .fill("#native-project-id", &project.to_string())
        .await?;
    browser.click("#native-yaml-editor > summary").await?;
    let source = browser.find("#native-yaml-source").await?;
    let value = browser
        .command(
            Method::GET,
            &format!("/element/{source}/property/value"),
            Value::Null,
        )
        .await?;
    assert_eq!(value, SOURCE);
    browser.click("#native-yaml-preview").await?;
    preview_graph(browser).await?;
    browser
        .fill("#native-yaml-source", crate::preview::UNKNOWN_KEY)
        .await?;
    cleared(browser, "#native-yaml-diagram").await?;
    cleared(browser, "#native-yaml-error").await?;
    browser.click("#native-yaml-preview").await?;
    browser
        .visible_text("#native-yaml-error", "line 2, column ")
        .await?;
    let error = browser.find("#native-yaml-error").await?;
    let message = browser
        .command(Method::GET, &format!("/element/{error}/text"), Value::Null)
        .await?;
    let text = message
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("editor error text missing"))?;
    assert!(
        text.contains("line 2, column "),
        "editor error must name line 2: {text}"
    );
    assert!(
        !text.contains("private_")
            && !text.contains("private_field")
            && !text.contains("private_value"),
        "editor error leaked source key: {text}"
    );
    cleared(browser, "#native-yaml-diagram").await?;
    assert_eq!(run_count(pool).await?, before);
    browser.fill("#native-yaml-source", SOURCE).await?;
    cleared(browser, "#native-yaml-error").await?;
    browser.click("#native-yaml-preview").await?;
    preview_graph(browser).await?;
    assert_eq!(run_count(pool).await?, before);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn native_browser_preview_editor_error_recovery() -> anyhow::Result<()> {
    let dist =
        std::path::PathBuf::from(std::env::var("SCARLETT_DIOXUS_UI_DIST")?).canonicalize()?;
    anyhow::ensure!(
        dist.join("index.html").is_file(),
        "UI dist has no index.html"
    );
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let home = tempfile::tempdir()?;
    let (server, client, base) = server(&db, &home, Some(&dist)).await?;
    let pool = PgPool::connect(&db.url()).await?;
    let runs = seed(&pool).await?;
    let browser = Browser::open(&client).await?;
    let result = inspect_error_recovery(&browser, &base, &pool, runs.project).await;
    let closed = browser.command(Method::DELETE, "", Value::Null).await;
    drop(browser);
    pool.close().await;
    drop(server);
    result?;
    closed?;
    Ok(())
}
