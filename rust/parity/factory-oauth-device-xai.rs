//! xAI (Grok) device sign-in (`auth/providers/xai.js`, RFC 8628 polling from `auth/device-code.js`).

use std::time::Duration;

use reqwest::Url;
use serde_json::{Map, Value, json};

use super::factory_oauth_device::{
    Started, Step, f64_field, number, post_form, read_json, send, text,
};

pub(super) const CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const DEVICE_CODE_URL: &str = "https://auth.x.ai/oauth2/device/code";
pub(super) const TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";
const SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const DEVICE_CODE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";
const DEFAULT_TOKEN_EXPIRES_IN_SECONDS: f64 = 3_600.0;
const DEFAULT_EXPIRES_IN_SECONDS: f64 = 600.0;
const DEFAULT_INTERVAL_SECONDS: f64 = 5.0;
pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const REFRESH_SKEW_MS: f64 = 300_000.0;
const MIN_INTERVAL_MS: f64 = 1_000.0;
const INITIAL_POLL_INTERVAL_MULTIPLIER: f64 = 1.2;
const SLOW_DOWN_POLL_INTERVAL_MULTIPLIER: f64 = 1.4;
const SLOW_DOWN_INTERVAL_INCREMENT_MS: f64 = 5_000.0;

/// `device-code.js` poll state, persisted under `state` in the pending object.
struct PollState {
    deadline_at: f64,
    interval_ms: f64,
    slow_down_responses: f64,
}

impl PollState {
    fn read(pending: &Value) -> Self {
        let state = pending.get("state").unwrap_or(&Value::Null);
        Self {
            deadline_at: f64_field(state, "deadlineAt").unwrap_or_default(),
            interval_ms: f64_field(state, "intervalMs").unwrap_or_default(),
            slow_down_responses: f64_field(state, "slowDownResponses").unwrap_or_default(),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "deadlineAt": number(self.deadline_at),
            "intervalMs": number(self.interval_ms),
            "slowDownResponses": number(self.slow_down_responses),
        })
    }

    /// `nextPollDelayMs`: the interval grown by the current multiplier, clamped to the deadline.
    fn next_poll_delay_ms(&self, now_ms: f64) -> f64 {
        let multiplier = if self.slow_down_responses > 0.0 {
            SLOW_DOWN_POLL_INTERVAL_MULTIPLIER
        } else {
            INITIAL_POLL_INTERVAL_MULTIPLIER
        };
        let remaining = (self.deadline_at - now_ms).max(0.0);
        (self.interval_ms * multiplier).ceil().min(remaining)
    }

    fn timeout_message(&self) -> &'static str {
        if self.slow_down_responses > 0.0 {
            "Device flow timed out after one or more slow_down responses. This is often caused by clock drift in WSL or VM environments. Please sync or restart the VM clock and try again."
        } else {
            "Device flow timed out"
        }
    }
}

/// `createDeviceCodePollState`: the interval and lifetime from the device-code response.
fn new_poll_state(
    interval_seconds: Option<f64>,
    expires_in_seconds: f64,
    now_ms: f64,
) -> PollState {
    let interval_seconds = interval_seconds
        .filter(|seconds| *seconds > 0.0)
        .unwrap_or(DEFAULT_INTERVAL_SECONDS);
    PollState {
        deadline_at: now_ms + expires_in_seconds * 1_000.0,
        interval_ms: MIN_INTERVAL_MS.max((interval_seconds * 1_000.0).floor()),
        slow_down_responses: 0.0,
    }
}

pub(super) async fn start(now_ms: f64) -> Result<Started, String> {
    let fields = [("client_id", CLIENT_ID), ("scope", SCOPE)];
    let response = send(post_form(DEVICE_CODE_URL, &fields, REQUEST_TIMEOUT)).await?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "Failed to initiate xAI device authorization: {}",
            status.as_u16()
        ));
    }
    let data = read_json(response).await?;
    let (Some(device_code), Some(user_code), Some(verification_uri)) = (
        text(&data, "device_code"),
        text(&data, "user_code"),
        text(&data, "verification_uri"),
    ) else {
        return Err("xAI device authorization response missing required fields".into());
    };
    // `verification_uri_complete ?? verification_uri`: only a missing or null value falls back.
    let raw_uri = match data.get("verification_uri_complete") {
        Some(value) if !value.is_null() => value.as_str().unwrap_or_default(),
        _ => verification_uri,
    };
    let url = validate_verification_uri(raw_uri)?;
    let expires_in = f64_field(&data, "expires_in")
        .filter(|seconds| *seconds > 0.0)
        .unwrap_or(DEFAULT_EXPIRES_IN_SECONDS);
    let state = new_poll_state(f64_field(&data, "interval"), expires_in, now_ms);
    let instructions = format!("Enter code: {user_code}");
    let next_poll_ms = state.next_poll_delay_ms(now_ms);
    let expires_at_ms = state.deadline_at;
    Ok(Started {
        pending: json!({
            "deviceCode": device_code,
            "userCode": user_code,
            "url": url,
            "instructions": instructions,
            "state": state.to_json(),
        }),
        url,
        user_code: user_code.to_owned(),
        instructions,
        expires_at_ms,
        next_poll_ms,
    })
}

pub(super) async fn poll(pending: &Value, now_ms: f64) -> Result<Step, String> {
    let state = PollState::read(pending);
    if now_ms >= state.deadline_at {
        return Ok(Step::Failed(state.timeout_message().to_owned()));
    }
    let device_code = text(pending, "deviceCode").unwrap_or_default();
    let fields = [
        ("grant_type", DEVICE_CODE_GRANT_TYPE),
        ("device_code", device_code),
        ("client_id", CLIENT_ID),
    ];
    let response = send(post_form(TOKEN_URL, &fields, REQUEST_TIMEOUT)).await?;
    if response.status().is_success() {
        let data = read_json(response).await?;
        return Ok(match credentials_from_token_response(&data, now_ms) {
            Ok(credentials) => Step::Complete(credentials),
            Err(message) => Step::Failed(message),
        });
    }
    let status = response.status().as_u16();
    // An unreadable body parses as `{}`; a body that parses to `null` makes `body.error` throw.
    let text = response.text().await.unwrap_or_default();
    let body = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({}));
    if body.is_null() {
        return Err("Cannot read properties of null (reading 'error')".into());
    }
    Ok(match body.get("error").and_then(Value::as_str) {
        Some("authorization_pending") => pending_step(&state, &body, pending, false, now_ms),
        Some("slow_down") => pending_step(&state, &body, pending, true, now_ms),
        Some("access_denied" | "authorization_denied") => {
            Step::Failed("xAI authorization was denied".into())
        }
        Some("expired_token") => {
            Step::Failed("xAI device code expired before authorization completed".into())
        }
        _ => Step::Failed(format!("xAI device authorization failed: {status}")),
    })
}

/// `stepDeviceCodePoll` for a poll that is still pending or slowed down.
fn pending_step(
    state: &PollState,
    body: &Value,
    pending: &Value,
    slow_down: bool,
    now_ms: f64,
) -> Step {
    let interval = f64_field(body, "interval").filter(|seconds| *seconds > 0.0);
    let next = if slow_down {
        PollState {
            deadline_at: state.deadline_at,
            interval_ms: match interval {
                Some(seconds) => seconds * 1_000.0,
                None => MIN_INTERVAL_MS.max(state.interval_ms + SLOW_DOWN_INTERVAL_INCREMENT_MS),
            },
            slow_down_responses: state.slow_down_responses + 1.0,
        }
    } else {
        PollState {
            deadline_at: state.deadline_at,
            interval_ms: match interval {
                Some(seconds) => MIN_INTERVAL_MS.max(seconds * 1_000.0),
                None => state.interval_ms,
            },
            slow_down_responses: state.slow_down_responses,
        }
    };
    let mut updated = pending.clone();
    updated["state"] = next.to_json();
    Step::Pending {
        next_ms: next.next_poll_delay_ms(now_ms),
        pending: Some(updated),
    }
}

/// `credentialsFromTokenResponse` with no previous tokens.
fn credentials_from_token_response(
    data: &Value,
    now_ms: f64,
) -> Result<Map<String, Value>, String> {
    let access = text(data, "access_token")
        .ok_or_else(|| "xAI token response missing access_token".to_owned())?;
    let refresh = text(data, "refresh_token")
        .ok_or_else(|| "xAI token response missing refresh_token".to_owned())?;
    let expires_in = f64_field(data, "expires_in")
        .filter(|seconds| *seconds > 0.0)
        .unwrap_or(DEFAULT_TOKEN_EXPIRES_IN_SECONDS);
    let mut credentials = Map::new();
    credentials.insert("access".to_owned(), json!(access));
    credentials.insert("refresh".to_owned(), json!(refresh));
    credentials.insert(
        "expires".to_owned(),
        number(now_ms + expires_in * 1_000.0 - REFRESH_SKEW_MS),
    );
    if let Some(id_token) = text(data, "id_token") {
        credentials.insert("idToken".to_owned(), json!(id_token));
    }
    Ok(credentials)
}

/// `validateVerificationUri`: an absolute https URL, normalised the way `URL.toString()` writes it.
fn validate_verification_uri(raw: &str) -> Result<String, String> {
    let parsed = Url::parse(raw)
        .map_err(|_| "xAI device authorization returned an invalid verification_uri".to_owned())?;
    if parsed.scheme() != "https" {
        return Err("xAI device authorization returned a non-https verification_uri".into());
    }
    Ok(parsed.to_string())
}
