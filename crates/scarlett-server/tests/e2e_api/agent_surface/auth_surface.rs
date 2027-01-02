use serde_json::json;

use crate::e2e_support::{Caller, Stack};

use super::expect;

const DB_GATE: &str =
    "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn unconfigured_auth_surface_reports_capabilities_and_login_state() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    let local = Caller::local();

    let capabilities = stack.get(&local, "/api/auth/capabilities").await?;
    expect(&capabilities, 200, "auth capabilities")?;
    anyhow::ensure!(
        capabilities.json["enabled"] == false,
        "unexpected auth configuration: {}",
        capabilities.text
    );

    let me = stack.get(&local, "/api/auth/me").await?;
    expect(&me, 200, "unconfigured current user")?;
    anyhow::ensure!(me.json.is_null(), "expected null current user: {}", me.text);

    let patterns = stack.get(&local, "/api/auth/permission-patterns").await?;
    expect(&patterns, 200, "permission patterns")?;
    anyhow::ensure!(
        patterns.json["patterns"].is_array(),
        "permission patterns missing: {}",
        patterns.text
    );

    let role = stack.get(&local, "/api/auth/roles/admin/permissions").await?;
    expect(&role, 403, "role permissions without admin principal")?;

    let sso_login = stack
        .get(&local, "/api/auth/sso/login?redirect_uri=https%3A%2F%2Fexample.invalid%2Fdone")
        .await?;
    expect(&sso_login, 404, "unconfigured SSO login")?;

    let callback = stack
        .get(&local, "/api/auth/sso/callback?code=abc&state=xyz")
        .await?;
    expect(&callback, 302, "unconfigured SSO callback")?;
    let location = callback
        .headers
        .get("location")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    anyhow::ensure!(
        location.contains("error="),
        "SSO callback did not report an error: {location}"
    );

    let invalid_callback = stack.get(&local, "/api/auth/sso/callback").await?;
    expect(&invalid_callback, 400, "SSO callback without parameters")?;

    let logout = stack.post(&local, "/api/auth/logout", &json!({})).await?;
    expect(&logout, 404, "logout")?;

    let refresh = stack
        .post(&local, "/api/auth/refresh", &json!({}))
        .await?;
    expect(&refresh, 404, "refresh")?;

    let sign_in = stack
        .post(
            &local,
            "/api/auth/credentials/sign-in",
            &json!({"email":"person@example.invalid","password":"**redacted**"}),
        )
        .await?;
    expect(&sign_in, 404, "unconfigured credential sign-in")?;

    let sign_up = stack
        .post(
            &local,
            "/api/auth/credentials/sign-up",
            &json!({"email":"person@example.invalid","password":"**redacted**","name":"Person"}),
        )
        .await?;
    expect(&sign_up, 404, "unconfigured credential sign-up")?;

    let bad_sign_in = stack
        .post(&local, "/api/auth/credentials/sign-in", &json!({}))
        .await?;
    expect(&bad_sign_in, 400, "invalid credential body")?;

    let anonymous = stack.get(&Caller::Anonymous, "/api/auth/me").await?;
    expect(&anonymous, 200, "anonymous current user")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn auth_callbacks_and_dev_token_login_enforce_local_and_configuration() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    let local = Caller::local();

    let github_connect = stack.get(&local, "/auth/github/connect").await?;
    expect(&github_connect, 302, "unconfigured github connect")?;
    let github_connect_anonymous = stack
        .get(&Caller::Anonymous, "/auth/github/connect")
        .await?;
    expect(&github_connect_anonymous, 401, "anonymous github connect")?;

    let gitlab_connect = stack.get(&local, "/auth/gitlab/connect").await?;
    expect(&gitlab_connect, 503, "unconfigured gitlab connect")?;
    anyhow::ensure!(
        gitlab_connect.json == json!({"error":"gitlab_oauth_not_configured"}),
        "unexpected gitlab connect body: {}",
        gitlab_connect.text
    );
    let gitlab_connect_anonymous = stack
        .get(&Caller::Anonymous, "/auth/gitlab/connect")
        .await?;
    expect(&gitlab_connect_anonymous, 401, "anonymous gitlab connect")?;

    let github_callback = stack.get(&local, "/auth/github/callback").await?;
    expect(&github_callback, 302, "unconfigured github callback")?;
    let github_location = github_callback
        .headers
        .get("location")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    anyhow::ensure!(
        github_location.contains("error="),
        "github callback did not report an error: {github_location}"
    );

    let gitlab_callback = stack.get(&local, "/auth/gitlab/callback").await?;
    expect(&gitlab_callback, 400, "gitlab callback without parameters")?;
    anyhow::ensure!(
        gitlab_callback.json == json!({"error":"invalid_gitlab_oauth_callback"}),
        "unexpected gitlab callback body: {}",
        gitlab_callback.text
    );

    let dev = stack
        .post(&local, "/auth/login/dev-token", &json!({"token":"invalid"}))
        .await?;
    anyhow::ensure!(
        matches!(dev.status, 401 | 409),
        "invalid dev token was accepted without configuration: {} {}",
        dev.status,
        dev.text
    );

    let anonymous = stack
        .post(&Caller::Anonymous, "/auth/login/dev-token", &json!({"token":"invalid"}))
        .await?;
    expect(&anonymous, 401, "anonymous dev-token login")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn local_auth_identity_and_channel_provider_gates_are_visible() -> anyhow::Result<()> {
    let _ = DB_GATE;
    let stack = Stack::start().await?;
    let local = Caller::local();

    let me = stack.get(&local, "/auth/me").await?;
    expect(&me, 200, "local auth identity")?;
    anyhow::ensure!(
        me.json["authenticated"] == true && me.json["user"]["userId"] == "local",
        "unexpected local identity: {}",
        me.text
    );

    let anonymous = stack.get(&Caller::Anonymous, "/auth/me").await?;
    expect(&anonymous, 200, "anonymous auth identity")?;
    anyhow::ensure!(
        anonymous.json["authenticated"] == false,
        "anonymous identity was authenticated: {}",
        anonymous.text
    );

    let platforms = stack.get(&local, "/api/channels/platforms").await?;
    expect(&platforms, 501, "channel platforms without provider registry")?;
    anyhow::ensure!(
        platforms.json
            == json!({
                "error":"Not implemented",
                "operation":"LIST_CHANNEL_PLATFORMS_ROUTE",
                "slice":"MA21",
                "dependency":"channel provider registry"
            }),
        "unexpected channel platform error: {}",
        platforms.text
    );

    let installations = stack
        .get(&local, "/api/channels/slack/installations")
        .await?;
    expect(&installations, 501, "channel installations without provider registry")?;
    Ok(())
}
