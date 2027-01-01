use super::*;
use ui_support::{ServerOptions, Support};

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
async fn bundle_without_wasm_fails() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("index.html"), "<main>shell</main>")?;
    let result = ui_support::bundle_dir_from(&dir.path().to_string_lossy().to_string());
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
