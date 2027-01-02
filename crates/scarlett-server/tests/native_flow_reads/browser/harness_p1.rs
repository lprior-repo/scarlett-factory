use super::*;
use std::time::{Duration, SystemTime};
use ui_support::{ServerOptions, Support, Watchdog};

fn set_mtime(path: &std::path::Path, when: SystemTime) -> anyhow::Result<()> {
    let file = std::fs::File::options().write(true).open(path)?;
    file.set_modified(when)?;
    Ok(())
}

fn make_bundle(dir: &std::path::Path, wasm_mtime: SystemTime) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir.join("wasm"))?;
    std::fs::write(dir.join("index.html"), "<main>shell</main>")?;
    std::fs::write(dir.join("wasm/app.wasm"), b"wasm")?;
    set_mtime(&dir.join("wasm/app.wasm"), wasm_mtime)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn finish_false_checks_console_panic() -> anyhow::Result<()> {
    let browser = Support::start().await?;
    browser.go(&format!("{}/dioxus/workflows", browser.base())).await?;
    browser.evaluate("console.error('panicked at probe')").await?;
    let result = browser.finish(false).await;
    assert!(result.is_err(), "finish(false) must fail on a console panic");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn finish_false_checks_severe_resource_error() -> anyhow::Result<()> {
    let browser = Support::start().await?;
    browser.go(&format!("{}/dioxus/workflows", browser.base())).await?;
    browser.evaluate("console.error('Failed to load resource: the server responded with a status of 500 (Internal Server Error)')").await?;
    let result = browser.finish(false).await;
    assert!(result.is_err(), "finish(false) must fail on an unallowed severe console error");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn finish_false_honours_allowed_status() -> anyhow::Result<()> {
    let browser = Support::start().await?;
    browser.allow_failed_request_with_status("/api/flow/", 404);
    browser.go(&format!("{}/dioxus/workflows", browser.base())).await?;
    browser.evaluate("console.error('Failed to load resource: the server responded with a status of 404 (Not Found) /api/flow/probe')").await?;
    browser.finish(false).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn bundle_fresh_passes() -> anyhow::Result<()> {
    let bundle = tempfile::tempdir()?;
    let src = tempfile::tempdir()?;
    std::fs::write(src.path().join("main.rs"), "fn main() {}")?;
    set_mtime(&src.path().join("main.rs"), SystemTime::UNIX_EPOCH)?;
    make_bundle(bundle.path(), SystemTime::now())?;
    let roots = vec![src.path().to_path_buf()];
    let result = ui_support::bundle_dir_from_with_roots(&bundle.path().to_string_lossy().to_string(), &roots);
    assert!(result.is_ok(), "fresh bundle must pass: {result:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn bundle_stale_fails() -> anyhow::Result<()> {
    let bundle = tempfile::tempdir()?;
    let src = tempfile::tempdir()?;
    std::fs::write(src.path().join("main.rs"), "fn main() {}")?;
    set_mtime(&src.path().join("main.rs"), SystemTime::now())?;
    make_bundle(bundle.path(), SystemTime::UNIX_EPOCH)?;
    let roots = vec![src.path().to_path_buf()];
    let result = ui_support::bundle_dir_from_with_roots(&bundle.path().to_string_lossy().to_string(), &roots);
    assert!(result.is_err(), "stale bundle must fail: {result:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn bundle_without_wasm_fails() -> anyhow::Result<()> {
    let bundle = tempfile::tempdir()?;
    std::fs::write(bundle.path().join("index.html"), "<main>shell</main>")?;
    let result = ui_support::bundle_dir_from_with_roots(&bundle.path().to_string_lossy().to_string(), &[]);
    assert!(result.is_err(), "bundle without wasm must fail: {result:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn exited_server_is_not_accepted() -> anyhow::Result<()> {
    let mut options = ServerOptions::default();
    options.extra_env.push(("DATABASE_URL".to_owned(), "postgres://127.0.0.1:9/db".to_owned()));
    let result = Support::with_server_options((1200, 900), options).await;
    assert!(result.is_err(), "exited server must not be accepted");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn server_options_and_stop_server() -> anyhow::Result<()> {
    let mut options = ServerOptions::default();
    options.extra_env.push(("SCARLETT_TURN_MODEL".to_owned(), "probe".to_owned()));
    let mut browser = Support::with_server_options((1200, 900), options).await?;
    let (server, _) = browser.process_ids();
    browser.stop_server().await;
    assert!(!std::path::Path::new(&format!("/proc/{server}")).exists(), "stop_server must kill server");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn watchdog_kills_children_when_parent_sigkilled() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut parent_cmd = std::process::Command::new("sleep");
    parent_cmd.arg("30");
    let parent = ui_support::Process::spawn(&mut parent_cmd)?;
    let mut child_cmd = std::process::Command::new("sleep");
    child_cmd.arg("60");
    let child = ui_support::Process::spawn(&mut child_cmd)?;
    let _watchdog = Watchdog::install(parent.pid(), &[child.pid()], dir.path())?;
    assert!(std::path::Path::new(&format!("/proc/{}", child.pid())).exists(), "child must be alive before kill");
    std::process::Command::new("kill").args(["-9", &parent.pid().to_string()]).status()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if !std::path::Path::new(&format!("/proc/{}", child.pid())).exists() { return Ok(()); }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    anyhow::bail!("watchdog did not kill child after parent SIGKILL")
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn intercept_fail_live_page() -> anyhow::Result<()> {
    let browser = Support::start().await?;
    browser.intercept_fail("/api/flow/", 500).await?;
    browser.go(&format!("{}/dioxus/workflows", browser.base())).await?;
    let status = browser.evaluate_async("fetch('/api/flow/probe').then(r => r.status).catch(() => 0)").await?;
    assert_eq!(status, 500, "intercept_fail must return 500 on live page");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires generated SCARLETT_DIOXUS_UI_DIST, chromedriver, sandboxed Chrome and PostgreSQL tools"]
async fn intercept_delay_live_page() -> anyhow::Result<()> {
    let browser = Support::start().await?;
    browser.intercept_delay("/api/flow/", 1500).await?;
    browser.go(&format!("{}/dioxus/workflows", browser.base())).await?;
    let elapsed = browser.evaluate_async("(async () => { const t = Date.now(); await fetch('/api/flow/probe'); return Date.now() - t; })()").await?;
    let waited = elapsed
        .as_i64()
        .ok_or_else(|| anyhow::anyhow!("intercept_delay returned no elapsed time"))?;
    assert!(waited >= 1500, "intercept_delay must delay live fetch: {elapsed}");
    Ok(())
}
