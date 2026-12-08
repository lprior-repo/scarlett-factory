//! Refresh-token exchanges (`refreshToken` in code-sdk `auth/providers/*.js`) for the four OAuth
//! providers the native API refreshes: OpenAI Codex, Anthropic, GitHub Copilot and xAI. Each
//! provider builds one upstream request from the stored credential and interprets the reply into
//! the credential fields the original returns, or the message it throws.

use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{Map, Value, json};

use super::factory_oauth_complete as anthropic;
use super::factory_oauth_device::{f64_field, number, post_form, post_json, send, text};
use super::factory_oauth_device_copilot as copilot;
use super::factory_oauth_device_openai as openai;
use super::factory_oauth_device_xai as xai;

const TOKEN_TIMEOUT: Duration = Duration::from_secs(15);
const OPENAI_REFRESH_FAILED: &str = "Failed to refresh OpenAI Codex token";
const OPENAI_ACCOUNT_MISSING: &str = "Failed to extract ChatGPT account id from OpenAI Codex token";
const OPENAI_DEFAULT_EXPIRES_IN_SECONDS: f64 = 3_600.0;
const XAI_DEFAULT_EXPIRES_IN_SECONDS: f64 = 3_600.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Provider {
    OpenAiCodex,
    Anthropic,
    GithubCopilot,
    Xai,
}

impl Provider {
    /// The provider a refresh key names, as the recorded fixtures key them. Only these four
    /// refresh natively.
    pub(super) fn of(provider_id: &str) -> Option<Self> {
        match provider_id {
            "openai" => Some(Self::OpenAiCodex),
            "anthropic" => Some(Self::Anthropic),
            "github-copilot" => Some(Self::GithubCopilot),
            "xai" => Some(Self::Xai),
            _ => None,
        }
    }

    /// The provider a stored sign-in belongs to, keyed by its auth provider id
    /// (`get_auth_provider_id`): OpenAI's auth id is `openai-codex`.
    pub(super) fn of_auth_id(auth_id: &str) -> Option<Self> {
        match auth_id {
            "openai-codex" => Some(Self::OpenAiCodex),
            other => Self::of(other),
        }
    }

    /// A transport failure. OpenAI Codex folds every failure of its exchange into one message.
    fn transport_error(self, message: String) -> String {
        match self {
            Self::OpenAiCodex => OPENAI_REFRESH_FAILED.to_owned(),
            _ => message,
        }
    }
}

/// `refreshToken`: the credential fields the original returns for `credential`, or the error it
/// throws. The caller stores the result as `{ type: "oauth", ...fields }`.
pub(super) async fn refresh(
    provider: Provider,
    credential: &Value,
    now_ms: f64,
) -> Result<Map<String, Value>, String> {
    let refresh = text(credential, "refresh").ok_or("Credential has no refresh token")?;
    let response = send(request(provider, credential, refresh))
        .await
        .map_err(|error| provider.transport_error(error))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|_| provider.transport_error("fetch failed".to_owned()))?;
    interpret(provider, credential, refresh, status, &bytes, now_ms)
}

/// The upstream request for `provider`, as the original sends it.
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

/// `refreshOpenAICodexToken`: the exchange itself fails with one message; the account id and
/// email are read from the id token, then the access token, then the stored credential.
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

/// `refreshAnthropicToken`: tokens are copied when present; expiry is pulled in five minutes.
/// A reply without `expires_in` yields a NaN expiry, which the JSON reply writes as `null`.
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

/// `refreshGitHubCopilotToken`: the Copilot token for the stored GitHub token, on the credential's
/// enterprise host when it has one.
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

/// `refreshXAIToken`: the rotated refresh and id tokens fall back to the stored ones.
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

    use reqwest::StatusCode;
    use serde_json::Value;

    use super::{Provider, interpret, request};

    /// Every recorded refresh exchange, one per `fixtures/oauth-refresh/*.json`.
    const FIXTURES: &[&str] = &[
        include_str!("fixtures/oauth-refresh/anthropic-http-failure.json"),
        include_str!("fixtures/oauth-refresh/anthropic-missing-expires-in.json"),
        include_str!("fixtures/oauth-refresh/anthropic-ported-success.json"),
        include_str!("fixtures/oauth-refresh/anthropic-success.json"),
        include_str!("fixtures/oauth-refresh/anthropic-upstream-400.json"),
        include_str!("fixtures/oauth-refresh/copilot-enterprise-success.json"),
        include_str!("fixtures/oauth-refresh/copilot-invalid-fields.json"),
        include_str!("fixtures/oauth-refresh/copilot-success.json"),
        include_str!("fixtures/oauth-refresh/copilot-upstream-401.json"),
        include_str!("fixtures/oauth-refresh/github-copilot-invalid-body.json"),
        include_str!("fixtures/oauth-refresh/github-copilot-missing-fields.json"),
        include_str!("fixtures/oauth-refresh/github-copilot-ported-enterprise.json"),
        include_str!("fixtures/oauth-refresh/github-copilot-ported-http-failure.json"),
        include_str!("fixtures/oauth-refresh/github-copilot-ported-success.json"),
        include_str!("fixtures/oauth-refresh/openai-codex-email-from-access-claim.json"),
        include_str!("fixtures/oauth-refresh/openai-codex-fallback-previous-account.json"),
        include_str!("fixtures/oauth-refresh/openai-codex-http-failure.json"),
        include_str!("fixtures/oauth-refresh/openai-codex-missing-refresh-in-body.json"),
        include_str!("fixtures/oauth-refresh/openai-codex-no-account-id.json"),
        include_str!("fixtures/oauth-refresh/openai-codex-success-access-claim.json"),
        include_str!("fixtures/oauth-refresh/openai-codex-success-id-token-wins.json"),
        include_str!("fixtures/oauth-refresh/openai-missing-refresh-token.json"),
        include_str!("fixtures/oauth-refresh/openai-no-account-id.json"),
        include_str!("fixtures/oauth-refresh/openai-success-access-claim-fallback.json"),
        include_str!("fixtures/oauth-refresh/openai-success-id-token.json"),
        include_str!("fixtures/oauth-refresh/openai-success-previous-account.json"),
        include_str!("fixtures/oauth-refresh/openai-upstream-401.json"),
        include_str!("fixtures/oauth-refresh/xai-default-expiry.json"),
        include_str!("fixtures/oauth-refresh/xai-http-failure.json"),
        include_str!("fixtures/oauth-refresh/xai-missing-access-token.json"),
        include_str!("fixtures/oauth-refresh/xai-missing-access.json"),
        include_str!("fixtures/oauth-refresh/xai-success-keeps-refresh-and-id-token.json"),
        include_str!("fixtures/oauth-refresh/xai-success-keeps-refresh-and-id.json"),
        include_str!("fixtures/oauth-refresh/xai-success-rotates.json"),
        include_str!("fixtures/oauth-refresh/xai-success.json"),
        include_str!("fixtures/oauth-refresh/xai-upstream-400.json"),
    ];

    /// Each recorded exchange: the request built from the stored credential matches the upstream
    /// call the original made, and the reply interprets to the credential or the error it threw.
    #[test]
    fn recorded_refresh_exchanges_match_the_original() {
        for raw in FIXTURES {
            let fixture: Value = serde_json::from_str(raw).expect("fixture parses");
            let name = fixture["name"].as_str().expect("fixture name");
            let provider = Provider::of(fixture["provider"].as_str().expect("provider"))
                .expect("native provider");
            let credential = &fixture["credential"];
            let refresh = credential["refresh"].as_str().expect("refresh token");
            let upstream = &fixture["upstream"];

            let built = request(provider, credential, refresh)
                .build()
                .expect("request builds");
            assert_eq!(
                built.method().as_str(),
                upstream["method"].as_str().expect("method"),
                "{name}: method"
            );
            assert_eq!(
                built.url().as_str(),
                upstream["url"].as_str().expect("url"),
                "{name}: url"
            );
            for (key, value) in upstream["headers"].as_object().expect("headers") {
                let sent = built
                    .headers()
                    .get(key.as_str())
                    .and_then(|v| v.to_str().ok());
                assert_eq!(sent, value.as_str(), "{name}: header {key}");
            }
            let body = built
                .body()
                .and_then(|body| body.as_bytes())
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned());
            assert_eq!(body.as_deref(), upstream["body"].as_str(), "{name}: body");
            if let Some(ms) = fixture["timeoutMs"].as_u64() {
                assert_eq!(
                    built.timeout(),
                    Some(&Duration::from_millis(ms)),
                    "{name}: timeout"
                );
            }

            let response = &fixture["response"];
            let code = response["status"].as_u64().expect("status");
            let status = StatusCode::from_u16(u16::try_from(code).expect("status fits"))
                .expect("status code");
            let bytes = match response["raw"].as_str() {
                Some(text) => text.as_bytes().to_vec(),
                None => serde_json::to_vec(&response["body"]).expect("body serializes"),
            };

            let outcome = &fixture["outcome"];
            let expected = if outcome["ok"].as_bool() == Some(true) {
                Ok(outcome["value"].clone())
            } else {
                Err(outcome["error"].as_str().expect("error message").to_owned())
            };
            let now_ms = fixture["nowMs"].as_f64().expect("nowMs");
            let actual =
                interpret(provider, credential, refresh, status, &bytes, now_ms).map(Value::Object);
            assert_eq!(actual, expected, "{name}: outcome");
        }
    }
}
