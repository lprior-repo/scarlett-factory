#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_integration_config.jsonl`, captured from the original
//! `SlackIntegration` class (`integrations/slack/integration.js`): the
//! constructor's checks, the `diagnostics()` object, and the `repoBackedSessions`
//! flag `channels()` sets. Capture method: rust/MAP.md ("factory-slack").

use factory_slack::integration_config::{
    ConfigError, Diagnostics, Mode, SlackIntegrationConfig, diagnostics, repo_backed_sessions,
    validate_config,
};
use serde_json::{Value, json};

const FIXTURES: &str = include_str!("fixtures/slack_integration_config.jsonl");

fn text(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_owned)
}

fn config_of(value: &Value) -> SlackIntegrationConfig {
    let mode = match value["mode"].as_str() {
        Some("socket") => Mode::Socket,
        Some("webhook") | None => Mode::Webhook,
        Some(other) => panic!("unknown mode {other}"),
    };
    SlackIntegrationConfig {
        mode,
        client_id: text(value, "clientId"),
        client_secret: text(value, "clientSecret"),
        signing_secret: text(value, "signingSecret"),
        app_token: text(value, "appToken"),
        bot_token: text(value, "botToken"),
        oidc_redirect_base_url: text(value, "oidcRedirectBaseUrl"),
        tools: value.get("tools").cloned(),
    }
}

fn error_kind(error: ConfigError) -> &'static str {
    match error {
        ConfigError::SigningSecretRequired => "signingSecretRequired",
        ConfigError::AppTokenRequired => "appTokenRequired",
        ConfigError::BotTokenRequired => "botTokenRequired",
        ConfigError::InvalidTools => "invalidTools",
    }
}

fn diagnostics_json(value: Diagnostics) -> Value {
    json!({
        "configured": value.configured,
        "botTokenConfigured": value.bot_token_configured,
        "oidcConfigured": value.oidc_configured,
        "repoBackedSessions": value.repo_backed_sessions,
    })
}

#[test]
fn integration_config_matches_captured_js() {
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let config = config_of(&case["config"]);
        let source_controls = case["sourceControls"].as_u64().map(|n| n as usize);
        let owner_present = case["ownerPresent"].as_bool().unwrap();
        let repo_backed = repo_backed_sessions(source_controls, owner_present);
        let actual = match validate_config(&config) {
            Ok(_) => json!({
                "constructed": true,
                "diagnostics": diagnostics_json(diagnostics(&config, repo_backed)),
            }),
            Err(error) => json!({"constructed": false, "errorKind": error_kind(error)}),
        };
        assert_eq!(actual, case["expected"], "mismatch for {}", case["name"]);
        cases += 1;
    }
    assert_eq!(cases, 15);
}
