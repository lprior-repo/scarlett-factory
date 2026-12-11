//! GitHub Copilot device sign-in (`auth/providers/github-copilot.js`), github.com only.

use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::{Map, Value, json};

use super::factory_oauth_device::{
    CLIENT, Started, Step, f64_field, number, post_form, read_json, send, text,
};

const CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
const DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
const ACCESS_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";
const COPILOT_TOKEN_URL: &str = "https://api.github.com/copilot_internal/v2/token";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const TIMEOUT: Duration = Duration::from_secs(15);
const COPILOT_UA: &str = "GitHubCopilotChat/0.35.0";
const INITIAL_MULTIPLIER: f64 = 1.2;
const SLOW_DOWN_MULTIPLIER: f64 = 1.4;
const SLOW_DOWN_INCREMENT_MS: f64 = 5_000.0;
/// The copilot token's expiry is pulled in by five minutes so it refreshes before it lapses.
const TOKEN_EXPIRY_MARGIN_MS: f64 = 300_000.0;
const CLOCK_DRIFT_TIMEOUT: &str = "Device flow timed out after one or more slow_down responses. This is often caused by clock drift in WSL or VM environments. Please sync or restart the VM clock and try again.";

pub(super) async fn start(now_ms: f64) -> Result<Started, String> {
    let fields = [("client_id", CLIENT_ID), ("scope", "read:user")];
    let response = send(
        post_form(DEVICE_CODE_URL, &fields, TIMEOUT)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, COPILOT_UA),
    )
    .await?;
    let data = fetch_json(response).await?;
    if !data.is_object() {
        return Err("Invalid device code response".into());
    }
    let (
        Some(device_code),
        Some(user_code),
        Some(verification_uri),
        Some(interval),
        Some(expires_in),
    ) = (
        data.get("device_code").and_then(Value::as_str),
        data.get("user_code").and_then(Value::as_str),
        data.get("verification_uri").and_then(Value::as_str),
        f64_field(&data, "interval"),
        f64_field(&data, "expires_in"),
    )
    else {
        return Err("Invalid device code response fields".into());
    };
    let interval_ms = (interval * 1_000.0).floor().max(1_000.0);
    let deadline = now_ms + expires_in * 1_000.0;
    let instructions = format!("Enter code: {user_code}");
    let next_poll_ms = (interval_ms * INITIAL_MULTIPLIER).ceil();
    Ok(Started {
        pending: json!({
            "domain": "github.com",
            "deviceCode": device_code,
            "userCode": user_code,
            "url": verification_uri,
            "instructions": instructions,
            "intervalMs": number(interval_ms),
            "intervalMultiplier": INITIAL_MULTIPLIER,
            "slowDownCount": 0,
            "deadlineAt": number(deadline),
        }),
        url: verification_uri.to_owned(),
        user_code: user_code.to_owned(),
        instructions,
        expires_at_ms: deadline,
        next_poll_ms,
    })
}

pub(super) async fn poll(pending: &Value, now_ms: f64) -> Result<Step, String> {
    // The route refuses anything but github.com; a flow never records an enterprise domain.
    if pending.get("domain").and_then(Value::as_str) != Some("github.com")
        || pending.get("enterpriseDomain").is_some()
    {
        return Ok(Step::Failed("Unsupported GitHub host".into()));
    }
    let slow_down_count = f64_field(pending, "slowDownCount").unwrap_or_default();
    let interval_ms = f64_field(pending, "intervalMs").unwrap_or_default();
    let multiplier = f64_field(pending, "intervalMultiplier").unwrap_or_default();
    let next_ms = (interval_ms * multiplier).ceil();
    if now_ms >= f64_field(pending, "deadlineAt").unwrap_or_default() {
        return Ok(Step::Failed(if slow_down_count > 0.0 {
            CLOCK_DRIFT_TIMEOUT.into()
        } else {
            "Device flow timed out".into()
        }));
    }
    let device_code = text(pending, "deviceCode").unwrap_or_default();
    let fields = [
        ("client_id", CLIENT_ID),
        ("device_code", device_code),
        ("grant_type", DEVICE_GRANT),
    ];
    let response = send(
        post_form(ACCESS_TOKEN_URL, &fields, TIMEOUT)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, COPILOT_UA),
    )
    .await?;
    let raw = fetch_json(response).await?;
    if let Some(github_token) = raw.get("access_token").and_then(Value::as_str) {
        return copilot_credentials(github_token).await;
    }
    if let Some(error) = raw.get("error").and_then(Value::as_str) {
        if error == "slow_down" {
            let new_interval_ms = match f64_field(&raw, "interval") {
                Some(seconds) if seconds > 0.0 => seconds * 1_000.0,
                _ => (interval_ms + SLOW_DOWN_INCREMENT_MS).max(1_000.0),
            };
            let mut next = pending.as_object().cloned().unwrap_or_default();
            next.insert("slowDownCount".into(), number(slow_down_count + 1.0));
            next.insert("intervalMs".into(), number(new_interval_ms));
            next.insert("intervalMultiplier".into(), json!(SLOW_DOWN_MULTIPLIER));
            return Ok(Step::Pending {
                next_ms: (new_interval_ms * SLOW_DOWN_MULTIPLIER).ceil(),
                pending: Some(Value::Object(next)),
            });
        }
        if error != "authorization_pending" {
            let description = text(&raw, "error_description")
                .map(|description| format!(": {description}"))
                .unwrap_or_default();
            return Ok(Step::Failed(format!(
                "Device flow failed: {error}{description}"
            )));
        }
    }
    Ok(Step::Pending {
        next_ms,
        pending: None,
    })
}

/// The Copilot token request for `github_token` against `url` (`refreshGitHubCopilotToken`).
pub(super) fn token_request(github_token: &str, url: &str) -> reqwest::RequestBuilder {
    CLIENT
        .get(url)
        .timeout(TIMEOUT)
        .header(ACCEPT, "application/json")
        .header(AUTHORIZATION, format!("Bearer {github_token}"))
        .header(USER_AGENT, COPILOT_UA)
        .header("Editor-Version", "vscode/1.107.0")
        .header("Editor-Plugin-Version", "copilot-chat/0.35.0")
        .header("Copilot-Integration-Id", "vscode-chat")
}

/// The credential fields a Copilot token reply yields for `github_token`.
pub(super) fn token_credentials(
    github_token: &str,
    raw: &Value,
) -> Result<Map<String, Value>, String> {
    if !raw.is_object() {
        return Err("Invalid Copilot token response".into());
    }
    let (Some(token), Some(expires_at)) = (
        raw.get("token").and_then(Value::as_str),
        f64_field(raw, "expires_at"),
    ) else {
        return Err("Invalid Copilot token response fields".into());
    };
    let mut credentials = Map::new();
    credentials.insert("refresh".into(), json!(github_token));
    credentials.insert("access".into(), json!(token));
    credentials.insert(
        "expires".into(),
        number(expires_at * 1_000.0 - TOKEN_EXPIRY_MARGIN_MS),
    );
    Ok(credentials)
}

/// Exchanges the GitHub OAuth token for a Copilot bearer token (`refreshGitHubCopilotToken`).
async fn copilot_credentials(github_token: &str) -> Result<Step, String> {
    let response = send(token_request(github_token, COPILOT_TOKEN_URL)).await?;
    let raw = fetch_json(response).await?;
    Ok(Step::Complete(token_credentials(github_token, &raw)?))
}

/// The non-2xx status line the SDK's `fetchJson` throws with, e.g. `401 Unauthorized`.
pub(super) fn status_error(status: reqwest::StatusCode) -> String {
    let reason = status.canonical_reason().unwrap_or_default();
    format!("{} {reason}", status.as_u16())
        .trim_end()
        .to_owned()
}

/// `fetchJson`: a non-2xx status throws with its status line; otherwise the body parses as JSON.
async fn fetch_json(response: reqwest::Response) -> Result<Value, String> {
    if !response.status().is_success() {
        return Err(status_error(response.status()));
    }
    read_json(response).await
}
