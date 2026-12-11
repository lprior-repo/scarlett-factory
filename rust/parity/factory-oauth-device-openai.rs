//! OpenAI Codex device sign-in (`auth/providers/openai-codex.js`).

use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::StatusCode;
use reqwest::header::USER_AGENT;
use serde_json::{Map, Value, json};

use super::factory_oauth_device::{
    Started, Step, f64_field, number, post_form, post_json, read_json, send, text,
};

pub(super) const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const ISSUER: &str = "https://auth.openai.com";
const VERIFY_URL: &str = "https://auth.openai.com/codex/device";
const CALLBACK_URL: &str = "https://auth.openai.com/deviceauth/callback";
const ORIGINATOR: &str = "mastracode";
const TIMEOUT: Duration = Duration::from_secs(15);
const DEADLINE_MS: f64 = 900_000.0;
const DEFAULT_INTERVAL_SECONDS: f64 = 5.0;
const JWT_CLAIM_PATH: &str = "https://api.openai.com/auth";
const UA: &str = "mastracode";

/// The issuer origin. A loopback override is honored only in the disposable parity lab, so the
/// fake upstream can stand in for `auth.openai.com` there and nowhere else.
pub(super) fn endpoint(path: &str) -> String {
    let issuer = if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").is_ok_and(|flag| flag == "yes")
        && let Ok(raw) = std::env::var("SCARLETT_PARITY_OPENAI_AUTH_URL")
        && reqwest::Url::parse(&raw)
            .is_ok_and(|url| matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
    {
        raw
    } else {
        ISSUER.to_owned()
    };
    format!("{issuer}{path}")
}

pub(super) async fn start(now_ms: f64) -> Result<Started, String> {
    let body = json!({"client_id": CLIENT_ID, "originator": ORIGINATOR});
    let response = send(
        post_json(
            &endpoint("/api/accounts/deviceauth/usercode"),
            &body,
            TIMEOUT,
        )
        .header(USER_AGENT, UA),
    )
    .await?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!(
            "Failed to initiate OpenAI Codex device authorization: {}",
            status.as_u16()
        ));
    }
    let data = read_json(response).await?;
    // `user_code ?? usercode`: the first field present, whether or not it is empty.
    let user_code = match data.get("user_code") {
        Some(value) if !value.is_null() => value.as_str(),
        _ => data.get("usercode").and_then(Value::as_str),
    }
    .filter(|code| !code.is_empty());
    let device_auth_id = text(&data, "device_auth_id");
    let (Some(device_auth_id), Some(user_code)) = (device_auth_id, user_code) else {
        return Err("OpenAI Codex device authorization response missing required fields".into());
    };
    let interval = match data.get("interval") {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(DEFAULT_INTERVAL_SECONDS),
        other => other
            .and_then(Value::as_str)
            .and_then(parse_int)
            .filter(|seconds| *seconds != 0.0)
            .unwrap_or(DEFAULT_INTERVAL_SECONDS),
    };
    let interval_ms = interval.max(1.0) * 1_000.0;
    let deadline = now_ms + DEADLINE_MS;
    let instructions = format!("Enter code: {user_code}");
    Ok(Started {
        pending: json!({
            "deviceAuthId": device_auth_id,
            "userCode": user_code,
            "url": VERIFY_URL,
            "instructions": instructions,
            "intervalMs": number(interval_ms),
            "deadlineAt": number(deadline),
        }),
        url: VERIFY_URL.to_owned(),
        user_code: user_code.to_owned(),
        instructions,
        expires_at_ms: deadline,
        next_poll_ms: interval_ms,
    })
}

pub(super) async fn poll(pending: &Value, now_ms: f64) -> Result<Step, String> {
    let interval_ms = f64_field(pending, "intervalMs").unwrap_or_default();
    if now_ms >= f64_field(pending, "deadlineAt").unwrap_or_default() {
        return Ok(Step::Failed(
            "OpenAI Codex device authorization timed out after 15 minutes".into(),
        ));
    }
    let body = json!({
        "device_auth_id": text(pending, "deviceAuthId").unwrap_or_default(),
        "user_code": text(pending, "userCode").unwrap_or_default(),
    });
    let response = send(
        post_json(&endpoint("/api/accounts/deviceauth/token"), &body, TIMEOUT)
            .header(USER_AGENT, UA),
    )
    .await?;
    let status = response.status();
    if !status.is_success() {
        return Ok(
            if status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND {
                Step::Pending {
                    next_ms: interval_ms,
                    pending: None,
                }
            } else {
                Step::Failed(format!(
                    "OpenAI Codex device authorization failed: {}",
                    status.as_u16()
                ))
            },
        );
    }
    let data = read_json(response).await?;
    let (Some(code), Some(verifier)) = (
        text(&data, "authorization_code"),
        text(&data, "code_verifier"),
    ) else {
        return Ok(Step::Failed(
            "OpenAI Codex device token response missing required fields".into(),
        ));
    };
    let fields = [
        ("grant_type", "authorization_code"),
        ("client_id", CLIENT_ID),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", CALLBACK_URL),
    ];
    let response = send(post_form(&endpoint("/oauth/token"), &fields, TIMEOUT)).await?;
    if !response.status().is_success() {
        return Ok(Step::Failed("Token exchange failed".into()));
    }
    let tokens = read_json(response).await?;
    let (Some(access), Some(refresh)) = (
        text(&tokens, "access_token"),
        text(&tokens, "refresh_token"),
    ) else {
        return Ok(Step::Failed("Token exchange failed".into()));
    };
    let expires_in = f64_field(&tokens, "expires_in").unwrap_or(3_600.0);
    let id_claims = text(&tokens, "id_token").and_then(decode_jwt);
    let access_claims = decode_jwt(access);
    let Some(account_id) = id_claims
        .as_ref()
        .and_then(account_id)
        .or_else(|| access_claims.as_ref().and_then(account_id))
    else {
        return Ok(Step::Failed(
            "Failed to extract ChatGPT account id from OpenAI Codex token".into(),
        ));
    };
    let email = id_claims
        .as_ref()
        .and_then(email)
        .or_else(|| access_claims.as_ref().and_then(email));
    let mut credentials = Map::new();
    credentials.insert("access".to_owned(), json!(access));
    credentials.insert("refresh".to_owned(), json!(refresh));
    credentials.insert("expires".to_owned(), number(now_ms + expires_in * 1_000.0));
    credentials.insert("accountId".to_owned(), json!(account_id));
    if let Some(email) = email {
        credentials.insert("email".to_owned(), json!(email));
    }
    Ok(Step::Complete(credentials))
}

/// `parseInt` on a string: optional sign then digits, `None` where JS gives `NaN`.
fn parse_int(text: &str) -> Option<f64> {
    let text = text.trim_start();
    let end = text
        .char_indices()
        .find(|(index, c)| !(c.is_ascii_digit() || (*index == 0 && matches!(c, '-' | '+'))))
        .map_or(text.len(), |(index, _)| index);
    text[..end].parse::<i64>().ok().map(|number| number as f64)
}

/// The claims of a JWT, unverified. `None` where the token is not a three-part JWT with JSON
/// claims.
pub(super) fn decode_jwt(token: &str) -> Option<Value> {
    let parts: Vec<&str> = token.split('.').collect();
    let [_, payload, _] = parts.as_slice() else {
        return None;
    };
    let mut encoded = payload.replace('-', "+").replace('_', "/");
    while encoded.len() % 4 != 0 {
        encoded.push('=');
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// `payload.chatgpt_account_id ?? payload[claim].chatgpt_account_id`, non-empty strings only.
pub(super) fn account_id(claims: &Value) -> Option<String> {
    claim_string(claims, "chatgpt_account_id").map(str::to_owned)
}

/// `payload.email ?? payload[claim].email`, non-empty strings only.
pub(super) fn email(claims: &Value) -> Option<String> {
    claim_string(claims, "email").map(str::to_owned)
}

/// The first of the top-level or namespaced claim that is present, and must then be non-empty.
fn claim_string<'a>(claims: &'a Value, key: &str) -> Option<&'a str> {
    claims
        .get(key)
        .filter(|value| !value.is_null())
        .or_else(|| claims.get(JWT_CLAIM_PATH).and_then(|claim| claim.get(key)))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}
