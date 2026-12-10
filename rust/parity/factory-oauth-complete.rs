//! Anthropic paste-code completion (`completeAnthropicLogin` in code-sdk
//! `auth/providers/anthropic.js`) and the forgiving pasted-input parser
//! (`parseAuthorizationInput` in code-sdk `auth/authorization-input.js`).

use std::sync::LazyLock;
use std::time::Duration;

use serde_json::{Map, Value, json};

const TOKEN_URL: &str = "https://console.anthropic.com/v1/oauth/token";
pub(super) const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const REDIRECT_URI: &str = "https://console.anthropic.com/oauth/code/callback";
const TOKEN_TIMEOUT: Duration = Duration::from_secs(15);
/// Refresh slightly before the server's expiry, as the installed SDK does.
pub(super) const EXPIRY_SKEW_MS: f64 = 300_000.0;

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(reqwest::Client::new);

/// The `(code, state)` pair a pasted value carries; `None` where the JS parser left the field undefined.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct AuthorizationInput {
    pub code: Option<String>,
    pub state: Option<String>,
}

/// Accepts a redirect URL, the `code#state` form, a raw query string, or a bare code, in that order.
pub(super) fn parse_authorization_input(input: &str) -> AuthorizationInput {
    let value = input.trim();
    if value.is_empty() {
        return AuthorizationInput::default();
    }
    if let Ok(url) = reqwest::Url::parse(value) {
        return from_query(url.query().unwrap_or_default());
    }
    if value.contains('#') {
        // JS `split("#", 2)`: anything after the second `#` is dropped.
        let mut parts = value.split('#');
        return AuthorizationInput {
            code: parts.next().map(str::to_owned),
            state: parts.next().map(str::to_owned),
        };
    }
    if value.contains("code=") {
        // `URLSearchParams` drops one leading `?`.
        return from_query(value.strip_prefix('?').unwrap_or(value));
    }
    AuthorizationInput {
        code: Some(value.to_owned()),
        state: None,
    }
}

fn from_query(query: &str) -> AuthorizationInput {
    let mut input = AuthorizationInput::default();
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "code" if input.code.is_none() => input.code = Some(value.into_owned()),
            "state" if input.state.is_none() => input.state = Some(value.into_owned()),
            _ => {}
        }
    }
    input
}

/// The token endpoint. A loopback override is honored only in the disposable parity lab, so the
/// fake upstream can stand in for `console.anthropic.com` there and nowhere else.
pub(super) fn token_endpoint() -> String {
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").is_ok_and(|flag| flag == "yes")
        && let Ok(raw) = std::env::var("SCARLETT_PARITY_ANTHROPIC_TOKEN_URL")
        && reqwest::Url::parse(&raw)
            .is_ok_and(|url| matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
    {
        return raw;
    }
    TOKEN_URL.to_owned()
}

/// `completeAnthropicLogin`: exchanges a pasted code for the credential fields, which the caller
/// stores as `{ type: "oauth", ...fields }`. Errors carry the exact message the route returns.
pub(super) async fn complete_anthropic(
    input: &str,
    verifier: &str,
    now_ms: i64,
) -> Result<Map<String, Value>, String> {
    let AuthorizationInput { code, state } = parse_authorization_input(input);
    let code = code
        .filter(|code| !code.is_empty())
        .ok_or_else(|| "Missing authorization code".to_owned())?;
    let state = match state {
        Some(state) if !state.is_empty() && state == verifier => state,
        _ => return Err("Invalid authorization state".to_owned()),
    };
    let body = json!({
        "grant_type": "authorization_code",
        "client_id": CLIENT_ID,
        "code": code,
        "state": state,
        "redirect_uri": REDIRECT_URI,
        "code_verifier": verifier,
    });
    let payload = serde_json::to_vec(&body).map_err(|error| error.to_string())?;
    let response = CLIENT
        .post(token_endpoint())
        .timeout(TOKEN_TIMEOUT)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(payload)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "The operation was aborted due to timeout".to_owned()
            } else {
                "fetch failed".to_owned()
            }
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("Token exchange failed: {}", status.as_u16()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "fetch failed".to_owned())?;
    let token: Value = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    let mut credentials = Map::new();
    // `undefined` fields are omitted from the stored JSON, as `JSON.stringify` does.
    if let Some(refresh) = token.get("refresh_token").filter(|value| !value.is_null()) {
        credentials.insert("refresh".to_owned(), refresh.clone());
    }
    if let Some(access) = token.get("access_token").filter(|value| !value.is_null()) {
        credentials.insert("access".to_owned(), access.clone());
    }
    let expires = token
        .get("expires_in")
        .and_then(Value::as_f64)
        .map_or(Value::Null, |seconds| {
            let expires = now_ms as f64 + seconds * 1_000.0 - EXPIRY_SKEW_MS;
            if expires.fract() == 0.0 {
                json!(expires as i64)
            } else {
                json!(expires)
            }
        });
    credentials.insert("expires".to_owned(), expires);
    Ok(credentials)
}
