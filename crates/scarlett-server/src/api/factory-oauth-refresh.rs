use rig_reqwest::reqwest;
use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{Map, Value, json};

use super::factory_oauth_complete as anthropic;
use super::factory_oauth_device::{f64_field, number, post_form, post_json, text};
use super::factory_oauth_device_copilot as copilot;
use super::factory_oauth_device_openai as openai;
use super::factory_oauth_device_xai as xai;

const TOKEN_TIMEOUT: Duration = Duration::from_secs(15);
const OPENAI_REFRESH_FAILED: &str = "Failed to refresh OpenAI Codex token";
const OPENAI_ACCOUNT_MISSING: &str = "Failed to extract ChatGPT account id from OpenAI Codex token";
const OPENAI_DEFAULT_EXPIRES_IN_SECONDS: f64 = 3_600.0;
const XAI_DEFAULT_EXPIRES_IN_SECONDS: f64 = 3_600.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Provider {
    OpenAiCodex,
    Anthropic,
    GithubCopilot,
    Xai,
}

impl Provider {
    fn of(provider_id: &str) -> Option<Self> {
        match provider_id {
            "openai" => Some(Self::OpenAiCodex),
            "anthropic" => Some(Self::Anthropic),
            "github-copilot" => Some(Self::GithubCopilot),
            "xai" => Some(Self::Xai),
            _ => None,
        }
    }
}

fn request(provider: Provider, credential: &Value, refresh: &str) -> reqwest::RequestBuilder {
    match provider {
        Provider::OpenAiCodex => post_form(
            &openai::endpoint("/oauth/token"),
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh),
                ("client_id", openai::CLIENT_ID),
            ],
            TOKEN_TIMEOUT,
        ),
        Provider::Anthropic => post_json(
            &anthropic::token_endpoint(),
            &json!({
                "grant_type": "refresh_token",
                "client_id": anthropic::CLIENT_ID,
                "refresh_token": refresh,
            }),
            TOKEN_TIMEOUT,
        ),
        Provider::GithubCopilot => {
            let domain = text(credential, "enterpriseUrl").unwrap_or("github.com");
            copilot::token_request(
                refresh,
                &format!("https://api.{domain}/copilot_internal/v2/token"),
            )
        }
        Provider::Xai => post_form(
            xai::TOKEN_URL,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", xai::CLIENT_ID),
                ("refresh_token", refresh),
            ],
            xai::REQUEST_TIMEOUT,
        ),
    }
}

fn interpret(
    provider: Provider,
    credential: &Value,
    refresh: &str,
    status: StatusCode,
    bytes: &[u8],
    now_ms: f64,
) -> Result<Map<String, Value>, String> {
    match provider {
        Provider::OpenAiCodex => openai_credentials(credential, status, bytes, now_ms),
        Provider::Anthropic => anthropic_credentials(status, bytes, now_ms),
        Provider::GithubCopilot => copilot_credentials(credential, refresh, status, bytes),
        Provider::Xai => xai_credentials(credential, refresh, status, bytes, now_ms),
    }
}

fn openai_credentials(
    credential: &Value,
    status: StatusCode,
    bytes: &[u8],
    now_ms: f64,
) -> Result<Map<String, Value>, String> {
    let tokens = status
        .is_success()
        .then(|| serde_json::from_slice::<Value>(bytes).ok())
        .flatten()
        .unwrap_or(Value::Null);
    let (Some(access), Some(refresh)) = (
        text(&tokens, "access_token"),
        text(&tokens, "refresh_token"),
    ) else {
        return Err(OPENAI_REFRESH_FAILED.to_owned());
    };
    let expires_in = f64_field(&tokens, "expires_in").unwrap_or(OPENAI_DEFAULT_EXPIRES_IN_SECONDS);
    let id_claims = text(&tokens, "id_token").and_then(openai::decode_jwt);
    let access_claims = openai::decode_jwt(access);
    let account_id = id_claims
        .as_ref()
        .and_then(openai::account_id)
        .or_else(|| access_claims.as_ref().and_then(openai::account_id))
        .or_else(|| text(credential, "accountId").map(str::to_owned))
        .ok_or_else(|| OPENAI_ACCOUNT_MISSING.to_owned())?;
    let email = id_claims
        .as_ref()
        .and_then(openai::email)
        .or_else(|| access_claims.as_ref().and_then(openai::email))
        .or_else(|| text(credential, "email").map(str::to_owned));
    let mut credentials = Map::new();
    credentials.insert("access".into(), json!(access));
    credentials.insert("refresh".into(), json!(refresh));
    credentials.insert("expires".into(), number(now_ms + expires_in * 1_000.0));
    credentials.insert("accountId".into(), json!(account_id));
    if let Some(email) = email {
        credentials.insert("email".into(), json!(email));
    }
    Ok(credentials)
}

fn anthropic_credentials(
    status: StatusCode,
    bytes: &[u8],
    now_ms: f64,
) -> Result<Map<String, Value>, String> {
    if !status.is_success() {
        return Err(format!(
            "Anthropic token refresh failed: {}",
            status.as_u16()
        ));
    }
    let tokens: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let mut credentials = Map::new();
    if let Some(access) = text(&tokens, "access_token") {
        credentials.insert("access".into(), json!(access));
    }
    if let Some(refresh) = text(&tokens, "refresh_token") {
        credentials.insert("refresh".into(), json!(refresh));
    }
    let expires = f64_field(&tokens, "expires_in").map_or(f64::NAN, |seconds| {
        now_ms + seconds * 1_000.0 - anthropic::EXPIRY_SKEW_MS
    });
    credentials.insert("expires".into(), number(expires));
    Ok(credentials)
}

fn copilot_credentials(
    credential: &Value,
    refresh: &str,
    status: StatusCode,
    bytes: &[u8],
) -> Result<Map<String, Value>, String> {
    if !status.is_success() {
        return Err(copilot::status_error(status));
    }
    let raw: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let mut credentials = copilot::token_credentials(refresh, &raw)?;
    if let Some(enterprise) = text(credential, "enterpriseUrl") {
        credentials.insert("enterpriseUrl".into(), json!(enterprise));
    }
    Ok(credentials)
}

fn xai_credentials(
    credential: &Value,
    refresh: &str,
    status: StatusCode,
    bytes: &[u8],
    now_ms: f64,
) -> Result<Map<String, Value>, String> {
    if !status.is_success() {
        return Err(format!("xAI token refresh failed: {}", status.as_u16()));
    }
    let tokens: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let Some(access) = text(&tokens, "access_token") else {
        return Err("xAI token response missing access_token".to_owned());
    };
    let expires_in = f64_field(&tokens, "expires_in")
        .filter(|seconds| *seconds > 0.0)
        .unwrap_or(XAI_DEFAULT_EXPIRES_IN_SECONDS);
    let mut credentials = Map::new();
    credentials.insert("access".into(), json!(access));
    credentials.insert(
        "refresh".into(),
        json!(text(&tokens, "refresh_token").unwrap_or(refresh)),
    );
    credentials.insert(
        "expires".into(),
        number(now_ms + expires_in * 1_000.0 - xai::REFRESH_SKEW_MS),
    );
    if let Some(id_token) = text(&tokens, "id_token").or_else(|| text(credential, "idToken")) {
        credentials.insert("idToken".into(), json!(id_token));
    }
    Ok(credentials)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::StatusCode;
    use serde_json::Value;

    use super::{Provider, interpret, request};

    

    
}
