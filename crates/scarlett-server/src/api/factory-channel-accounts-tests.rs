use super::*;
use axum::http::header;
use std::{error::Error, time::Duration};
use tokio::{process::Command, sync::watch, time::timeout};
use tower::ServiceExt as _;

const CHANNEL: &str = "/web/channel-accounts";
const CHILD_PROFILE: &str = "SCARLETT_CHANNEL_ACCOUNTS_CHILD";
type TestResult<T> = Result<T, Box<dyn Error>>;

#[tokio::test]
async fn unregistered_channel_accounts_are_independent_of_platform_credentials() -> TestResult<()> {
    if let Ok(profile) = std::env::var(CHILD_PROFILE) {
        return mounted_cases(&profile).await;
    }

    // Given separate cold processes with no Slack registration and no inherited credentials.
    let name = module_path!()
        .split_once("::")
        .ok_or("missing test module")?
        .1;
    let test =
        format!("{name}::unregistered_channel_accounts_are_independent_of_platform_credentials");
    let executable = std::env::current_exe()?;
    let home = tempfile::tempdir()?;
    for (profile, token, secret, project) in [
        ("absent", "", "", ""),
        ("blank", " ", "  ", ""),
        ("token-no-project", "synthetic", "", ""),
        ("secret-with-project", "", "synthetic", "synthetic-project"),
    ] {
        let mut command = Command::new(&executable);
        command
            .args(["--exact", &test, "--nocapture"])
            .env_clear()
            .env("HOME", home.path())
            .env("MASTRA_SKIP_DOTENV", "1")
            .env(CHILD_PROFILE, profile)
            .env("MASTRA_PLATFORM_ACCESS_TOKEN", token)
            .env("MASTRA_PLATFORM_SECRET_KEY", secret)
            .env("MASTRA_PROJECT_ID", project)
            .kill_on_drop(true);
        let output = timeout(Duration::from_secs(10), command.output()).await??;
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{profile}: {stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

async fn mounted_cases(profile: &str) -> TestResult<()> {
    let storage = crate::units::factory_mastra_api_agent_controller::test_support::storage_at(
        "postgres://unused@127.0.0.1:1/unneeded",
    );
    let (_shutdown, shutdown_rx) = watch::channel(false);
    let runtime = DispatchRuntime::new(storage.pool.clone(), shutdown_rx);
    let app = router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        Original::Disabled,
        runtime,
    );

    // When the request traverses the production route and shared HTTP gates,
    // Platform config must not manufacture a Slack registration or call an upstream.
    let response = send(&app, Method::GET, "/web/channel-accounts?probe=1", true).await?;
    assert_eq!(response.status(), StatusCode::OK, "{profile}");
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(response.headers()[header::VARY], "Origin");
    assert_eq!(
        response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "https://example.test"
    );
    assert_eq!(
        response.headers()[header::ACCESS_CONTROL_EXPOSE_HEADERS],
        "Content-Length,X-Requested-With,WWW-Authenticate"
    );
    assert_eq!(
        to_bytes(response.into_body(), 4096).await?,
        r#"{"accounts":[],"canConnect":false,"reason":"not_registered"}"#
    );

    for (method, status, body) in [
        (Method::HEAD, StatusCode::OK, ""),
        (Method::OPTIONS, StatusCode::NO_CONTENT, ""),
        (Method::POST, StatusCode::NOT_FOUND, "404 Not Found"),
    ] {
        let response = send(&app, method, CHANNEL, false).await?;
        assert_eq!(response.status(), status, "{profile}");
        assert_eq!(to_bytes(response.into_body(), 4096).await?, body);
    }
    let linear = send(&app, Method::GET, "/web/linear/status", false).await?;
    let unconfigured = matches!(profile, "absent" | "blank");
    assert_eq!(
        linear.status(),
        if unconfigured {
            StatusCode::OK
        } else {
            StatusCode::NOT_IMPLEMENTED
        }
    );
    Ok(())
}

async fn send(app: &Router, method: Method, path: &str, with_origin: bool) -> TestResult<Response> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost");
    if with_origin {
        request = request
            .header(header::ORIGIN, "https://example.test")
            .header(header::ACCEPT, "text/html");
    }
    Ok(app.clone().oneshot(request.body(Body::empty())?).await?)
}
