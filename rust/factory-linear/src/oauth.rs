//! Linear OAuth: authorize URL, code exchange, token refresh, and access-token
//! freshness. Port of `integrations/linear/integration.js` (`buildAuthorizeUrl`,
//! `exchangeOAuthCode`, `refreshAccessToken`, `#requestTokens`,
//! `getFreshAccessToken`, `canPostComments`).
//!
//! The JS single-flight map (one refresh per org across concurrent callers) is ported
//! in [`crate::refresh`]; this module is the synchronous single-caller projection of
//! the same rules, and shares its form-building and response normalization (see
//! `rust/MAP.md`).

use serde_json::Value;

use crate::error::LinearError;
use crate::transport::{HttpBody, HttpRequest, HttpResponse, LinearHttp};

pub const AUTHORIZE_URL: &str = "https://linear.app/oauth/authorize";
pub const TOKEN_URL: &str = "https://api.linear.app/oauth/token";
/// Scope requested at authorization time.
pub const REQUESTED_SCOPE: &str = "read,comments:create";
/// Tokens expiring within this window count as expired and are refreshed early.
pub const TOKEN_REFRESH_SKEW_MS: i64 = 60_000;

/// The client credentials and HTTP seam for the token endpoint.
pub struct OAuthApp<'a> {
    pub http: &'a dyn LinearHttp,
    pub client_id: &'a str,
    pub client_secret: &'a str,
}

/// The org's stored Linear connection, as the token rules read it.
/// `expires_at_ms` is absolute epoch milliseconds; `None` never expires.
#[derive(Debug, Clone, PartialEq)]
pub struct Connection {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: Option<i64>,
    pub scope: Option<String>,
}

/// A token set as Linear's token endpoint returned it.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_ms: Option<i64>,
    pub scope: Option<String>,
}

/// The host's connection storage. `update` mirrors the JS `storage.connections.update`:
/// `apply` receives the row as it is at write time, so the merge is never based on a stale read.
pub trait ConnectionStore {
    fn load(&self, org_id: &str) -> Result<Option<Connection>, LinearError>;
    fn update(
        &self,
        org_id: &str,
        apply: &dyn Fn(Connection) -> Connection,
    ) -> Result<(), LinearError>;
}

/// `canPostComments`: scopes split on whitespace or commas; `comments:create`, `write`
/// or `admin` grant posting. A missing scope counts as read-only.
pub fn can_post_comments(scope: Option<&str>) -> bool {
    let Some(scope) = scope else {
        return false;
    };
    scope
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .any(|s| matches!(s, "comments:create" | "write" | "admin"))
}

/// `buildAuthorizeUrl`. `prompt=consent` forces the workspace picker on reconnect.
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

/// `application/x-www-form-urlencoded` encoding, as `URLSearchParams` produces it.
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
    /// `exchangeOAuthCode`: trade an authorization code for a token set.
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

    /// `refreshAccessToken`. Linear rotates refresh tokens, so the returned set replaces the stored one.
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

    /// `#requestTokens`: form POST with client credentials appended, then the response normalized.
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

/// The token request form: the grant parameters plus the client credentials, in the order
/// `URLSearchParams({...params, client_id, client_secret})` serializes them.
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

/// `#requestTokens` after the `fetch`: a non-2xx status is a token request failure, a 2xx
/// body without an access token is an error, and the normalized token set carries the expiry
/// as `now + expires_in * 1000`. Shared by the synchronous [`OAuthApp`] and the asynchronous
/// refresh coordinator ([`crate::refresh`]), which fetch through different seams.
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
    let access_token = body["access_token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .ok_or(LinearError::TokenNoAccessToken { label })?;
    Ok(TokenSet {
        access_token: access_token.to_owned(),
        refresh_token: body["refresh_token"].as_str().map(str::to_owned),
        expires_at_ms: body["expires_in"]
            .as_f64()
            .map(|secs| now_ms + (secs * 1000.0) as i64),
        scope: body["scope"].as_str().map(str::to_owned),
    })
}

/// `#updateTokens`' row merge: the rotated tokens replace the row's tokens, and the
/// scope is kept when the response carried none (`tokens.scope ?? data.scope`).
pub fn apply_tokens(connection: Connection, tokens: &TokenSet) -> Connection {
    Connection {
        access_token: tokens.access_token.clone(),
        refresh_token: tokens.refresh_token.clone(),
        expires_at_ms: tokens.expires_at_ms,
        scope: tokens.scope.clone().or(connection.scope),
    }
}

/// `getFreshAccessToken`. `connection` is the caller's snapshot. An unexpired token is
/// returned as is. Otherwise the stored row is re-read: if it is still expired, the
/// refresh runs against the row's refresh token and the rotated set is stored; if another
/// caller has already refreshed it, that token is returned. A 400/401 from the refresh
/// endpoint, or a missing row or refresh token, means reauthorization is required.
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

/// A refresh token the JS would treat as present (`!connection.refreshToken` is false).
pub(crate) fn usable(token: Option<&str>) -> Option<&str> {
    token.filter(|t| !t.is_empty())
}

/// `expiresAt - skew <= now`. A missing expiry never expires.
pub(crate) fn is_expiring(expires_at_ms: Option<i64>, now_ms: i64) -> bool {
    expires_at_ms.is_some_and(|expires| expires - TOKEN_REFRESH_SKEW_MS <= now_ms)
}
