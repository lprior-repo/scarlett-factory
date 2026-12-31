use super::*;
use axum::http::header;
use std::{error::Error, time::Duration};
use tokio::{process::Command, time::timeout};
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
            .env("SCARLETT_SKIP_DOTENV", "1")
            .env(CHILD_PROFILE, profile)
            .env("SCARLETT_PLATFORM_ACCESS_TOKEN", token)
            .env("SCARLETT_PLATFORM_SECRET_KEY", secret)
            .env("SCARLETT_PROJECT_ID", project)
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
    let storage = crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(
        "postgres://unused@127.0.0.1:1/unneeded",
    );
    let app = crate::units::test_app(storage);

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

    for (body, expected_status, expected_body) in [
        (
            serde_json::json!({"agentId":"missing-agent","unexpected":true}),
            StatusCode::BAD_REQUEST,
            serde_json::json!({
                "error":"Invalid request body",
                "issues":[{"field":"unexpected","message":"Unrecognized key"}]
            }),
        ),
        (
            serde_json::json!({"agentId":"missing-agent","options":"wrong-type"}),
            StatusCode::BAD_REQUEST,
            serde_json::json!({
                "error":"Invalid request body",
                "issues":[{"field":"options","message":"Invalid input: expected object, received string"}]
            }),
        ),
        (
            serde_json::json!({"agentId":"missing-agent"}),
            StatusCode::NOT_FOUND,
            serde_json::json!({"error":"Channel \"slack\" is not registered. Available: none"}),
        ),
        (
            serde_json::json!({"agentId":"missing-agent","options":{}}),
            StatusCode::NOT_FOUND,
            serde_json::json!({"error":"Channel \"slack\" is not registered. Available: none"}),
        ),
    ] {
        let response = send_json(&app, "/api/channels/slack/connect", body).await?;
        assert_eq!(response.status(), expected_status, "{profile}");
        let actual_body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
        assert_eq!(actual_body, expected_body, "{profile}");
    }

    let linear = send(&app, Method::GET, "/web/linear/status", false).await?;
    assert_eq!(linear.status(), StatusCode::OK, "{profile}");
    assert_eq!(linear.headers()[header::CONTENT_TYPE], "application/json");
    assert_eq!(
        to_bytes(linear.into_body(), 4096).await?,
        r#"{"enabled":false,"connected":false,"workspace":null,"reason":"missing_config","diagnostics":{"linearAppConfigured":false,"factoryAuthEnabled":true,"appDbConfigured":true}}"#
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
    } else {
        request = request.header(header::ORIGIN, "http://localhost");
    }
    Ok(app.clone().oneshot(request.body(Body::empty())?).await?)
}

async fn send_json(app: &Router, path: &str, body: serde_json::Value) -> TestResult<Response> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    Ok(app.clone().oneshot(request).await?)
}
