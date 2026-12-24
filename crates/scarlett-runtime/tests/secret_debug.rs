//! `{:?}` on a value that holds a credential must never print the credential.

use scarlett_runtime::linear::{oauth, platform_foundation::ConnectionCredential, refresh};
use scarlett_runtime::slack::{connect::OidcConfig, integration_config::SlackIntegrationConfig};
use scarlett_runtime::workspace_sandbox::repository::RepoPlan;

const SECRET: &str = "not-a-real-secret-value";

fn assert_hidden(value: &impl std::fmt::Debug) {
    let printed = format!("{value:?} {value:#?}");
    assert!(!printed.contains(SECRET), "leaked: {printed}");
    assert!(printed.contains("[redacted]"), "not marked: {printed}");
}

#[test]
fn debug_output_hides_credentials() {
    let secret = || SECRET.to_owned();
    assert_hidden(&oauth::Connection {
        access_token: secret(),
        refresh_token: Some(secret()),
        expires_at_ms: None,
        scope: None,
    });
    assert_hidden(&oauth::TokenSet {
        access_token: secret(),
        refresh_token: Some(secret()),
        expires_at_ms: None,
        scope: None,
    });
    assert_hidden(&refresh::StoredConnection {
        access_token: secret(),
        refresh_token: Some(secret()),
        expires_at_ms: None,
        scope: None,
        workspace_name: None,
        workspace_url_key: None,
    });
    assert_hidden(&ConnectionCredential {
        r#type: "oauth".to_owned(),
        access_token: secret(),
    });
    assert_hidden(&OidcConfig {
        client_id: "client".to_owned(),
        client_secret: secret(),
        redirect_base_url: "http://localhost".to_owned(),
        ui_origin: None,
    });
    assert_hidden(&SlackIntegrationConfig {
        client_secret: Some(secret()),
        signing_secret: Some(secret()),
        app_token: Some(secret()),
        bot_token: Some(secret()),
        ..SlackIntegrationConfig::default()
    });
    assert_hidden(&RepoPlan {
        clone_url: "https://example.invalid/repo.git".to_owned(),
        default_branch: "main".to_owned(),
        branch: "work".to_owned(),
        base_branch: "main".to_owned(),
        username: "x-access-token".to_owned(),
        token: secret(),
        setup_command: None,
    });
}
