use super::*;

fn alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

fn failure_shots() -> anyhow::Result<usize> {
    let directory = std::env::var_os("SCARLETT_UI_FAILURE_SHOTS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("scarlett-ui-failures"));
    if !directory.is_dir() {
        return Ok(0);
    }
    let prefix = format!("ui-failure-{}-", std::process::id());
    let mut count = 0;
    for entry in std::fs::read_dir(directory)? {
        if entry?.file_name().to_string_lossy().starts_with(&prefix) {
            count += 1;
        }
    }
    Ok(count)
}

fn processes_using(marker: &str) -> anyhow::Result<Vec<u32>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(raw) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if String::from_utf8_lossy(&raw).contains(marker) {
            found.push(pid);
        }
    }
    Ok(found)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn console_error_fails_and_failed_run_leaves_no_process() -> anyhow::Result<()> {
    let browser = ui_support::Support::start().await?;
    let (server, driver) = browser.process_ids();
    let marker = browser.profile().display().to_string();
    assert!(alive(server) && alive(driver));
    assert!(!processes_using(&marker)?.is_empty());
    browser
        .go(&format!("{}/dioxus/workflows", browser.base()))
        .await?;
    browser.assert_no_browser_exceptions().await?;
    browser.evaluate("console.error('harness-probe')").await?;
    let failure = browser
        .assert_no_browser_exceptions()
        .await
        .expect_err("a console error must fail the harness");
    assert!(
        failure.to_string().contains("error=1"),
        "unexpected failure: {failure}"
    );
    let shots = failure_shots()?;
    drop(browser);
    assert_eq!(
        failure_shots()?,
        shots + 1,
        "unclean end must save a screenshot"
    );
    assert!(!alive(server), "server outlived the harness");
    assert!(!alive(driver), "driver outlived the harness");
    let mut leftover = processes_using(&marker)?;
    for _ in 0..50 {
        if leftover.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        leftover = processes_using(&marker)?;
    }
    assert!(leftover.is_empty(), "browser processes left: {leftover:?}");
    Ok(())
}
