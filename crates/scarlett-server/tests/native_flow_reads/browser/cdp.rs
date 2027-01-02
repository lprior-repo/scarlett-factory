use super::*;

const MAX_AX_NODES: usize = 20_000;

async fn execute(browser: &Support, command: &str, params: Value) -> anyhow::Result<Value> {
    browser
        .command(
            Method::POST,
            "/goog/cdp/execute",
            json!({"cmd": command, "params": params}),
        )
        .await
}

async fn reveal(browser: &Support, selector: &str) -> anyhow::Result<()> {
    let document = execute(browser, "DOM.getDocument", json!({"depth": 0})).await?;
    let root = document["root"]["nodeId"]
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("DevTools document missing"))?;
    let selected = execute(
        browser,
        "DOM.querySelector",
        json!({"nodeId": root, "selector": selector}),
    )
    .await?;
    let node = selected["nodeId"]
        .as_i64()
        .filter(|id| *id > 0)
        .ok_or_else(|| anyhow::anyhow!("DevTools fixture selector missing"))?;
    execute(
        browser,
        "DOM.scrollIntoViewIfNeeded",
        json!({"nodeId": node}),
    )
    .await?;
    Ok(())
}

async fn accessible_heading(browser: &Support, heading: &str) -> anyhow::Result<()> {
    let tree = execute(browser, "Accessibility.getFullAXTree", json!({})).await?;
    let nodes = tree["nodes"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("DevTools accessibility tree missing"))?;
    anyhow::ensure!(
        !nodes.is_empty() && nodes.len() <= MAX_AX_NODES,
        "invalid accessibility tree size"
    );
    anyhow::ensure!(
        nodes.iter().any(|node| {
            node["ignored"] == false
                && node["role"]["value"] == "heading"
                && node["name"]["value"] == heading
        }),
        "fixture accessibility heading missing"
    );
    Ok(())
}

pub(super) async fn capture(
    browser: &Support,
    label: &str,
    selector: &str,
    heading: &str,
) -> anyhow::Result<()> {
    let Some(directory) = std::env::var_os("SCARLETT_NATIVE_QA_SHOTS") else {
        return Ok(());
    };
    let directory = std::path::PathBuf::from(directory).canonicalize()?;
    let target = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .canonicalize()?;
    anyhow::ensure!(
        directory.is_dir() && directory.starts_with(target),
        "QA shots must use an existing project target directory"
    );
    anyhow::ensure!(
        matches!(label, "preview" | "selected-run" | "combine-output"),
        "invalid fixture shot label"
    );
    reveal(browser, selector).await?;
    accessible_heading(browser, heading).await?;
    let reply = execute(
        browser,
        "Page.captureScreenshot",
        json!({"format": "png", "captureBeyondViewport": false, "fromSurface": true}),
    )
    .await?;
    let encoded = reply["data"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("DevTools screenshot missing"))?;
    anyhow::ensure!(
        !encoded.is_empty() && encoded.len() <= 12 * 1024 * 1024,
        "screenshot encoding exceeds fixture bound"
    );
    let png = base64::engine::general_purpose::STANDARD.decode(encoded)?;
    anyhow::ensure!(
        png.len() <= 9 * 1024 * 1024 && png.starts_with(b"\x89PNG\r\n\x1a\n"),
        "invalid fixture screenshot"
    );
    std::fs::write(directory.join(format!("native-{label}.png")), png)?;
    Ok(())
}
