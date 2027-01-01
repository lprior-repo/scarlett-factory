use super::*;
use anyhow::Context as _;
use std::collections::BTreeMap;

#[path = "cdp.rs"]
mod cdp;
#[path = "preview.rs"]
mod preview;
#[path = "question.rs"]
mod question;
#[path = "start.rs"]
mod start;

const SOURCE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../scarlett-flow/examples/structured.yaml"
));

const LONG_SOURCE: &str = r#"version: scarlett/v1
name: long-timeline
when:
  manual: {}
steps:
  - id: n1
    set:
      output: v1
      value: '1'
  - id: n2
    needs: [n1]
    set:
      output: v2
      value: '$v1 + 1'
  - id: n3
    needs: [n2]
    set:
      output: v3
      value: '$v2 + 1'
  - id: n4
    needs: [n3]
    set:
      output: v4
      value: '$v3 + 1'
  - id: n5
    needs: [n4]
    set:
      output: v5
      value: '$v4 + 1'
  - id: n6
    needs: [n5]
    set:
      output: v6
      value: '$v5 + 1'
  - id: n7
    needs: [n6]
    set:
      output: v7
      value: '$v6 + 1'
  - id: n8
    needs: [n7]
    set:
      output: v8
      value: '$v7 + 1'
  - id: n9
    needs: [n8]
    set:
      output: v9
      value: '$v8 + 1'
  - id: n10
    needs: [n9]
    set:
      output: v10
      value: '$v9 + 1'
  - id: n11
    needs: [n10]
    set:
      output: v11
      value: '$v10 + 1'
  - id: n12
    needs: [n11]
    set:
      output: v12
      value: '$v11 + 1'
  - id: done
    needs: [n12]
    finish:
      result: v12
"#;

async fn completed_run(pool: &PgPool) -> anyhow::Result<(Uuid, Uuid)> {
    completed_run_with_source(pool, SOURCE, "structured-browser").await
}

async fn completed_run_with_source(
    pool: &PgPool,
    source: &str,
    key: &str,
) -> anyhow::Result<(Uuid, Uuid)> {
    owner::install(pool).await?;
    let project = Uuid::new_v4();
    sqlx::query("INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1, 'local', 'local', 'Structured browser fixture', now(), now())")
        .bind(project).execute(pool).await?;
    let run = owner::start_yaml(pool, &project.to_string(), key, source, json!({})).await?;
    let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await?;
    let mut driver = owner::Owner::new(
        pool.to_owned(),
        "structured-browser-owner".to_owned(),
        "structured-browser-machine".to_owned(),
        owner::StandardPolicy::default(),
    );
    anyhow::ensure!(
        driver.claim(shard).await?,
        "owner could not claim fixture shard"
    );
    for _ in 0..32 {
        driver.tick().await?;
        let report = owner::inspect(pool, &project.to_string(), run).await?;
        if report["status"] == "success" {
            drop(driver);
            return Ok((project, run));
        }
        anyhow::ensure!(report["status"] == "running", "structured run failed");
    }
    anyhow::bail!("structured run did not complete within 32 ticks")
}

async fn committed(pool: &PgPool, run: Uuid) -> anyhow::Result<Value> {
    Ok(sqlx::query_scalar("SELECT jsonb_build_object('run', to_jsonb(r), 'records', (SELECT coalesce(jsonb_agg(to_jsonb(rec) ORDER BY execution, first_seq), '[]'::jsonb) FROM flow.record rec WHERE rec.run_id = r.run_id)) FROM flow.run r WHERE r.run_id = $1")
        .bind(run).fetch_one(pool).await?)
}

fn assert_report(report: &Value, project: Uuid, run: Uuid) -> anyhow::Result<()> {
    assert_eq!(report["project"], project.to_string());
    assert_eq!(report["run_id"], run.to_string());
    assert_eq!(report["status"], "success");
    assert_eq!(report["result"], 42);
    assert_eq!(report["execution"], 0);
    assert!(report.get("history_error").is_none());
    let outcomes = report["outcomes"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing recorded outcomes"))?;
    for (node, output) in [
        ("seed", 20),
        ("double", 40),
        ("delta", 2),
        ("combine", 42),
        ("done", 42),
    ] {
        let matching: Vec<_> = outcomes
            .iter()
            .filter(|item| item["node"] == node)
            .collect();
        assert_eq!(matching.len(), 1, "outcome count for {node}");
        assert_eq!(matching[0]["output"], output, "output for {node}");
    }
    Ok(())
}

async fn timeline_page(
    browser: &Browser<'_>,
    frames: &[Value],
    end: usize,
    total: usize,
) -> anyhow::Result<()> {
    let first = end - frames.len() + 1;
    let range = format!("Frames {first}–{end} of {total}");
    browser
        .visible_text("#native-timeline-range", &range)
        .await?;
    for (selector, enabled) in [
        ("button#native-timeline-older", first > 1),
        ("button#native-timeline-newer", end < total),
    ] {
        let id = browser.find(selector).await?;
        let actual = browser
            .command(Method::GET, &format!("/element/{id}/enabled"), Value::Null)
            .await?;
        assert_eq!(actual, enabled, "{selector} at {range}");
    }
    let id = browser.find("pre#native-timeline-json").await?;
    let text = browser
        .command(Method::GET, &format!("/element/{id}/text"), Value::Null)
        .await?;
    let visible: Vec<Value> =
        serde_json::from_str(text.as_str().context("missing timeline JSON")?)?;
    assert_eq!(visible, frames, "{range}");
    Ok(())
}

async fn timeline_navigation(browser: &Browser<'_>, report: &Value) -> anyhow::Result<()> {
    let frames = report["timeline"].as_array().context("missing timeline")?;
    let pages: Vec<_> = frames.rchunks(10).collect();
    anyhow::ensure!(pages.len() > 1, "fixture must exercise older frames");
    browser
        .visible_text("#native-timeline-older:not([disabled])", "Older frames")
        .await?;
    for (index, page) in pages.iter().enumerate() {
        if index > 0 {
            browser.click("#native-timeline-older").await?;
        }
        timeline_page(browser, page, frames.len() - index * 10, frames.len()).await?;
    }
    for (index, page) in pages.iter().enumerate().rev().skip(1) {
        browser.click("#native-timeline-newer").await?;
        timeline_page(browser, page, frames.len() - index * 10, frames.len()).await?;
    }
    Ok(())
}

async fn selected_run(
    browser: &Browser<'_>,
    base: &str,
    project: Uuid,
    run: Uuid,
    report: &Value,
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
        .visible_text(&format!("{SECTION} > h3"), &run.to_string())
        .await?;
    browser
        .visible_text(&format!("{SECTION} dl dd:first-of-type"), "success")
        .await?;
    let result = format!("{SECTION} > section:first-of-type pre");
    browser.visible_text(&result, "42").await?;
    let id = browser.find(&result).await?;
    let text = browser
        .command(Method::GET, &format!("/element/{id}/text"), Value::Null)
        .await?;
    assert_eq!(text.as_str().map(str::trim), Some("42"));
    cdp::capture(browser, "selected-run", &result, "Native workflow run")
        .await
        .context("selected run: DevTools screenshot")?;
    if report["timeline"]
        .as_array()
        .map_or(false, |frames| frames.len() > 10)
    {
        timeline_navigation(browser, report)
            .await
            .context("selected run: navigate committed timeline")?;
    }
    browser
        .click(&format!("{SECTION} a[href$='/diagram']"))
        .await
        .context("selected run: click diagram link")?;
    diagram_tab(
        browser,
        &format!("{base}/api/flow/{project}/runs/{run}/diagram"),
        "combine",
    )
    .await
    .context("selected run: locate and switch diagram tab")
}

async fn graph_nodes(browser: &Browser<'_>) -> anyhow::Result<BTreeMap<String, String>> {
    let vertices = browser
        .command(
            Method::POST,
            "/elements",
            json!({"using": "css selector", "value": "svg a.vertex"}),
        )
        .await?;
    let vertices = vertices
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing graph nodes"))?;
    assert_eq!(vertices.len(), 6);
    let mut nodes = BTreeMap::new();
    for vertex in vertices {
        let id = vertex[ELEMENT]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing vertex id"))?;
        let href = browser
            .command(
                Method::GET,
                &format!("/element/{id}/attribute/href"),
                Value::Null,
            )
            .await?;
        let href = href
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing vertex href"))?;
        let selector = format!("svg a.vertex[href='{href}'] text");
        let label = browser.find(&selector).await?;
        let text = browser
            .command(Method::GET, &format!("/element/{label}/text"), Value::Null)
            .await?;
        let name = text
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("missing node label"))?;
        browser.visible_text(&selector, name).await?;
        anyhow::ensure!(
            nodes.insert(name.to_owned(), href.to_owned()).is_none(),
            "duplicate graph label"
        );
    }
    assert_eq!(
        nodes.keys().map(String::as_str).collect::<Vec<_>>(),
        ["combine", "delta", "done", "double", "seed", "split"]
    );
    Ok(nodes)
}

async fn graph_edges(
    browser: &Browser<'_>,
    nodes: &BTreeMap<String, String>,
) -> anyhow::Result<()> {
    let edges = browser
        .command(
            Method::POST,
            "/elements",
            json!({"using": "css selector", "value": "svg path.edge"}),
        )
        .await?;
    assert_eq!(edges.as_array().map(Vec::len), Some(6));
    for (from, to) in [
        ("seed", "split"),
        ("split", "double"),
        ("split", "delta"),
        ("double", "combine"),
        ("delta", "combine"),
        ("combine", "done"),
    ] {
        let from = nodes
            .get(from)
            .ok_or_else(|| anyhow::anyhow!("missing edge source"))?
            .trim_start_matches('#');
        let to = nodes
            .get(to)
            .ok_or_else(|| anyhow::anyhow!("missing edge target"))?
            .trim_start_matches('#');
        let id = browser
            .find(&format!(
                "svg path.edge[data-from='{from}'][data-to='{to}']"
            ))
            .await?;
        let visible = browser
            .command(
                Method::GET,
                &format!("/element/{id}/displayed"),
                Value::Null,
            )
            .await?;
        assert_eq!(visible, true);
        let geometry = browser
            .command(
                Method::GET,
                &format!("/element/{id}/attribute/d"),
                Value::Null,
            )
            .await?;
        assert!(
            geometry
                .as_str()
                .is_some_and(|path| path.starts_with("M ") && path.contains(" C "))
        );
    }
    Ok(())
}

async fn combine_output(
    browser: &Browser<'_>,
    nodes: &BTreeMap<String, String>,
) -> anyhow::Result<()> {
    let anchor = nodes
        .get("combine")
        .ok_or_else(|| anyhow::anyhow!("combine node absent"))?;
    let suffix = anchor
        .strip_prefix("#n")
        .ok_or_else(|| anyhow::anyhow!("invalid combine node anchor"))?;
    browser
        .visible_text(&format!("svg text#outcome{suffix}"), "success · attempts 1")
        .await
        .context("diagram: recorded combine status and attempt count")?;
    browser
        .click(&format!("svg a.vertex[href='{anchor}']"))
        .await
        .context("diagram: click combine SVG anchor")?;
    let url = browser
        .command(Method::GET, "/url", Value::Null)
        .await
        .context("diagram: read URL after combine anchor click")?;
    assert!(url.as_str().is_some_and(|url| url.ends_with(anchor)));
    browser
        .visible_text(&format!("article{anchor} h2"), "combine")
        .await
        .context("diagram: locate combine detail heading")?;
    browser
        .click(&format!("article{anchor} details summary"))
        .await
        .context("diagram: expand combine output summary")?;
    let output = format!("article{anchor} pre[aria-label='Node output']");
    browser
        .visible_text(&output, "42")
        .await
        .context("diagram: observe expanded combine output")?;
    let id = browser.find(&output).await?;
    assert_eq!(
        browser
            .command(Method::GET, &format!("/element/{id}/text"), Value::Null)
            .await?,
        "42"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn structured_yaml_owner_http_ui_and_svg_replay() -> anyhow::Result<()> {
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
    let (project, run) = completed_run(&pool).await?;
    let before = committed(&pool, run).await?;
    let browser = Browser::open(&client).await?;
    let result = async {
        let path = format!("/api/flow/{project}/runs/{run}");
        let report = execution_report(&client, &base, &path).await?;
        assert_report(&report, project, run)?;
        preview::inspect(&browser, &base, &pool, project)
            .await
            .context("structured replay: YAML preview")?;
        selected_run(&browser, &base, project, run, &report)
            .await
            .context("structured replay: selected run navigation")?;
        let nodes = graph_nodes(&browser)
            .await
            .context("structured replay: visible SVG nodes")?;
        graph_edges(&browser, &nodes)
            .await
            .context("structured replay: visible SVG edges")?;
        combine_output(&browser, &nodes)
            .await
            .context("structured replay: combine interaction")?;
        let combine = nodes
            .get("combine")
            .ok_or_else(|| anyhow::anyhow!("combine node absent"))?;
        cdp::capture(
            &browser,
            "combine-output",
            &format!("article{combine}"),
            "combine",
        )
        .await?;
        assert_eq!(execution_report(&client, &base, &path).await?, report);
        assert_eq!(committed(&pool, run).await?, before);
        browser.assert_no_browser_exceptions().await?;
        anyhow::Ok(())
    }
    .await;
    let closed = browser.command(Method::DELETE, "", Value::Null).await;
    drop(browser);
    pool.close().await;
    drop(server);
    result?;
    closed?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn timeline_pagination_browser() -> anyhow::Result<()> {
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
    let (project, run) = completed_run_with_source(&pool, LONG_SOURCE, "long-timeline").await?;
    let browser = Browser::open(&client).await?;
    let path = format!("/api/flow/{project}/runs/{run}");
    let report = execution_report(&client, &base, &path).await?;
    anyhow::ensure!(
        report["timeline"]
            .as_array()
            .map_or(false, |frames| frames.len() > 10),
        "long fixture must exercise older timeline pages"
    );
    browser.go(&format!("{base}/dioxus/workflows")).await?;
    browser
        .fill("#native-project-id", &project.to_string())
        .await?;
    browser.fill("#native-run-id", &run.to_string()).await?;
    browser
        .click(&format!("{SECTION} button[type=submit]"))
        .await?;
    browser
        .visible_text(&format!("{SECTION} > h3"), &run.to_string())
        .await?;
    timeline_navigation(&browser, &report).await?;
    browser.assert_no_browser_exceptions().await?;
    Ok(())
}
