use super::*;

async fn run_count(pool: &PgPool) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM flow.run")
        .fetch_one(pool)
        .await?)
}

async fn graph_cleared(browser: &Browser<'_>) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let elements = browser
            .command(
                Method::POST,
                "/elements",
                json!({"using": "css selector", "value": "#native-yaml-diagram"}),
            )
            .await?;
        if elements.as_array().is_some_and(Vec::is_empty) {
            return Ok(());
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "stale YAML preview graph remained"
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
    browser.fill("#native-yaml-source", "steps: [").await?;
    graph_cleared(browser).await?;
    browser.click("#native-yaml-preview").await?;
    browser.visible_text("#native-yaml-error", "").await?;
    let error = browser.find("#native-yaml-error").await?;
    let message = browser
        .command(Method::GET, &format!("/element/{error}/text"), Value::Null)
        .await?;
    assert!(message.as_str().is_some_and(|text| !text.trim().is_empty()));
    graph_cleared(browser).await?;
    assert_eq!(run_count(pool).await?, before);
    Ok(())
}
