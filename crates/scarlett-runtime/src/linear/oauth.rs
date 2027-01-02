use serde_json::Value;

use crate::linear::error::LinearError;
use crate::linear::transport::{HttpBody, HttpRequest, HttpResponse, LinearHttp};

pub const AUTHORIZE_URL: &str = "https://linear.app/oauth/authorize";
pub const TOKEN_URL: &str = "https://api.linear.app/oauth/token";
pub const REQUESTED_SCOPE: &str = "read,comments:create";
pub const TOKEN_REFRESH_SKEW_MS: i64 = 60_000;

pub struct OAuthApp<'a> {
    pub http: &'a dyn LinearHttp,
    pub client_id: &'a str,
    pub client_secret: &'a str,
}

#[derive(Clone, PartialEq)]
pub struct Connection {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: Option<i64>,
    pub scope: Option<String>,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection")
            .field("access_token", &"[redacted]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[redacted]"),
            )
            .field("expires_at_ms", &self.expires_at_ms)
            .field("scope", &self.scope)
            .finish()
    }
}

#[derive(Clone, PartialEq)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: Option<i64>,
    pub scope: Option<String>,
}

impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet")
            .field("access_token", &"[redacted]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[redacted]"),
            )
            .field("expires_at_ms", &self.expires_at_ms)
            .field("scope", &self.scope)
            .finish()
    }
}

pub trait ConnectionStore {
    fn load(&self, org_id: &str) -> Result<Option<Connection>, LinearError>;
    fn update(
        &self,
        org_id: &str,
        apply: &dyn Fn(Connection) -> Connection,
    ) -> Result<(), LinearError>;
}

pub fn can_post_comments(scope: Option<&str>) -> bool {
    let Some(scope) = scope else {
        return false;
    };
    scope
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .any(|s| matches!(s, "comments:create" | "write" | "admin"))
}

pub fn build_authorize_url(client_id: &str, redirect_uri: &str, state: &str) -> String {
    let pairs = [
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("response_type", "code"),
        ("scope", REQUESTED_SCOPE),
        ("state", state),
        ("prompt", "consent"),
    ];
    let query = pairs
        .iter()
        .map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{AUTHORIZE_URL}?{query}")
}

fn form_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(char::from(byte));
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

impl OAuthApp<'_> {
    pub fn exchange_code(
        &self,
        code: &str,
        redirect_uri: &str,
        now_ms: i64,
    ) -> Result<TokenSet, LinearError> {
        self.request_tokens(
            &[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", redirect_uri),
            ],
            "token exchange",
            now_ms,
        )
    }

    pub fn refresh(&self, refresh_token: &str, now_ms: i64) -> Result<TokenSet, LinearError> {
        self.request_tokens(
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ],
            "token refresh",
            now_ms,
        )
    }

    fn request_tokens(
        &self,
        params: &[(&str, &str)],
        label: &'static str,
        now_ms: i64,
    ) -> Result<TokenSet, LinearError> {
        let form = token_form(params, self.client_id, self.client_secret);
        let request = HttpRequest {
            url: TOKEN_URL,
            headers: vec![(
                "content-type",
                "application/x-www-form-urlencoded".to_owned(),
            )],
            body: HttpBody::Form(form),
        };
        let response = self.http.post(&request)?;
        normalize_token_response(&response, label, now_ms)
    }
}

pub fn token_form(
    params: &[(&str, &str)],
    client_id: &str,
    client_secret: &str,
) -> Vec<(String, String)> {
    let mut form: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    form.push(("client_id".to_owned(), client_id.to_owned()));
    form.push(("client_secret".to_owned(), client_secret.to_owned()));
    form
}

fn nonnegative_float_to_i64(value: f64) -> Option<i64> {
    if !value.is_finite() || value < 0.0 || value > 9_223_372_036_854_775_808.0 {
        return None;
    }
    if value == 9_223_372_036_854_775_808.0 {
        return Some(i64::MAX);
    }
    if value < 1.0 {
        return Some(0);
    }
    let bits = value.to_bits();
    let exponent = match i32::try_from((bits >> 52) & 0x7ff) {
        Ok(exponent) => exponent - 1023,
        Err(_) => return None,
    };
    let mantissa = (bits & 0x000f_ffff_ffff_ffff) | 0x0010_0000_0000_0000;
    let shift = 52 - exponent;
    let magnitude = if shift >= 0 {
        let shift = match u32::try_from(shift) {
            Ok(shift) => shift,
            Err(_) => return None,
        };
        match mantissa.checked_shr(shift) {
            Some(magnitude) => magnitude,
            None => return None,
        }
    } else {
        let shift = match u32::try_from(-shift) {
            Ok(shift) => shift,
            Err(_) => return None,
        };
        match mantissa.checked_shl(shift) {
            Some(magnitude) => magnitude,
            None => return None,
        }
    };
    match i64::try_from(magnitude) {
        Ok(value) => Some(value),
        Err(_) => None,
    }
}

pub fn normalize_token_response(
    response: &HttpResponse,
    label: &'static str,
    now_ms: i64,
) -> Result<TokenSet, LinearError> {
    if !(200..300).contains(&response.status) {
        return Err(LinearError::TokenRequest {
            label,
            status: response.status,
        });
    }
    let body: Value =
        serde_json::from_str(&response.body).map_err(|e| LinearError::Transport(e.to_string()))?;
    let access_token = body
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .ok_or(LinearError::TokenNoAccessToken { label })?;
    let expires_at_ms = match body.get("expires_in").and_then(Value::as_f64) {
        Some(secs) => {
            // Linear supplies a duration in seconds. Refuse nonsensical or
            // unrepresentable values rather than allowing float-to-int
            // saturation followed by overflowing timestamp arithmetic.
            if !secs.is_finite() || secs < 0.0 {
                return Err(LinearError::Transport(
                    "Linear returned an invalid token lifetime".to_owned(),
                ));
            }
            let lifetime_ms = (secs * 1000.0).floor();
            let lifetime_ms = match nonnegative_float_to_i64(lifetime_ms) {
                Some(lifetime_ms) => lifetime_ms,
                None => {
                    return Err(LinearError::Transport(
                        "Linear returned an unrepresentable token lifetime".to_owned(),
                    ));
                }
            };
            Some(now_ms.checked_add(lifetime_ms).ok_or_else(|| {
                LinearError::Transport("Linear token expiry is out of range".to_owned())
            })?)
        }
        None => None,
    };
    Ok(TokenSet {
        access_token: access_token.to_owned(),
        refresh_token: body
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_owned),
        expires_at_ms,
        scope: body.get("scope").and_then(Value::as_str).map(str::to_owned),
    })
}

pub fn apply_tokens(connection: Connection, tokens: &TokenSet) -> Connection {
    Connection {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at_ms: tokens.expires_at_ms,
        scope: tokens.scope.clone().or(connection.scope),
    }
}

pub fn fresh_access_token(
    app: &OAuthApp<'_>,
    store: &dyn ConnectionStore,
    org_id: &str,
    connection: &Connection,
    now_ms: i64,
) -> Result<String, LinearError> {
    if !is_expiring(connection.expires_at_ms, now_ms) {
        return Ok(connection.access_token.clone());
    }
    if usable(connection.refresh_token.as_deref()).is_none() {
        return Err(LinearError::ReauthRequired);
    }
    let latest = store.load(org_id)?.ok_or(LinearError::ReauthRequired)?;
    if !is_expiring(latest.expires_at_ms, now_ms) {
        return Ok(latest.access_token);
    }
    let refresh_token =
        usable(latest.refresh_token.as_deref()).ok_or(LinearError::ReauthRequired)?;
    let tokens = match app.refresh(refresh_token, now_ms) {
        Ok(tokens) => tokens,
        Err(LinearError::TokenRequest {
            status: 400 | 401, ..
        }) => return Err(LinearError::ReauthRequired),
        Err(error) => return Err(error),
    };
    store.update(org_id, &|row| apply_tokens(row, &tokens))?;
    Ok(tokens.access_token)
}

pub(crate) fn usable(token: Option<&str>) -> Option<&str> {
    token.filter(|t| !t.is_empty())
}

pub(crate) fn is_expiring(expires_at_ms: Option<i64>, now_ms: i64) -> bool {
    expires_at_ms.is_some_and(|expires| expires.saturating_sub(TOKEN_REFRESH_SKEW_MS) <= now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(expires_in: serde_json::Value) -> HttpResponse {
        HttpResponse {
            status: 200,
            retry_after: None,
            body: serde_json::json!({
                "access_token": "access",
                "expires_in": expires_in,
            })
            .to_string(),
        }
    }

    #[test]
    fn token_expiry_rejects_unrepresentable_lifetime_and_timestamp() {
        assert!(matches!(
            normalize_token_response(&response(serde_json::json!(1e16)), "refresh", 1_000),
            Err(LinearError::Transport(_))
        ));
        assert!(matches!(
            normalize_token_response(&response(serde_json::json!(10.0)), "refresh", i64::MAX - 1,),
            Err(LinearError::Transport(_))
        ));
        assert!(matches!(
            normalize_token_response(&response(serde_json::json!(-1.0)), "refresh", 1_000),
            Err(LinearError::Transport(_))
        ));
    }

    #[test]
    fn expiry_check_handles_extreme_persisted_timestamps() {
        assert!(is_expiring(Some(i64::MIN), 0));
        assert!(!is_expiring(Some(i64::MAX), i64::MIN));
    }
}
