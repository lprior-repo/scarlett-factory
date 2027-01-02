use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{Duration, Utc};
use rig_reqwest::reqwest;
use serde_json::{Value, json};
use sqlx::types::Json;
use std::sync::Arc;
use uuid::Uuid;

use super::oauth_random::random_uuid;
use super::request_auth::{RequestAuth, resolve_request_auth};
use super::gitlab::DirectGitLab;
use super::sandbox_env_input::secret_read::read_secret;
use super::{ProjectReads, native_json};

const SESSION_TTL_MINUTES: i64 = 10;
const CODE_LIMIT: usize = 64 * 1024;

pub(super) async fn connect(storage: ProjectReads, request: Request) -> Response {
    let headers = request.headers();
    let auth = match resolve_request_auth(&request) {
        Ok(auth) if local_credential_operator(&request) && auth.org_id == "local" && auth.user_id == "local" => auth,
        _ => return native_json(StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"}), headers),
    };
    let Some(client_id) = nonempty_env("GITLAB_OAUTH_CLIENT_ID") else {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"gitlab_oauth_not_configured"}),
            headers,
        );
    };
    if nonempty_env("GITLAB_OAUTH_CLIENT_SECRET").is_none() {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"gitlab_oauth_not_configured"}),
            headers,
        );
    }
    let Some(redirect_uri) =
        nonempty_env("GITLAB_OAUTH_REDIRECT_URI").or_else(|| configured_redirect_uri(&request))
    else {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"gitlab_oauth_not_configured"}),
            headers,
        );
    };
    let base_url = gitlab_base_url();
    let Some(mut url) = oauth_endpoint(&base_url, "authorize") else {
        return native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error":"gitlab_oauth_not_configured"}), headers);
    };
    let state = match random_uuid() {
        Ok(state) => state,
        Err(error) => return error.response(headers),
    };
    let inserted = sqlx::query(
        "INSERT INTO oauth_login_sessions (session_id, org_id, user_id, provider, kind, credential_scope, pending, expires_at, next_poll_at, created_at) VALUES ($1, $2, $3, 'gitlab', 'authorization-code', NULL, $4, $5, NULL, now())",
    )
    .bind(&state)
    .bind(&auth.org_id)
    .bind(&auth.user_id)
    .bind(Json(json!({"redirectUri": redirect_uri, "baseUrl": base_url})))
    .bind(Utc::now() + Duration::minutes(SESSION_TTL_MINUTES))
    .execute(&storage.pool)
    .await;
    if let Err(error) = inserted {
        tracing::warn!(%error, "GitLab OAuth state reservation failed");
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal Server Error"}),
            headers,
        );
    }
    url.query_pairs_mut()
        .append_pair("client_id", &client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", "api read_user")
        .append_pair("state", &state)
        .append_pair("prompt", "consent");
    redirect(headers, url.as_str())
}

pub(super) async fn callback(storage: ProjectReads, request: Request) -> Response {
    let headers = request.headers();
    let auth = match callback_auth(&request) {
        Ok(auth) if auth.org_id == "local" && auth.user_id == "local" => auth,
        _ => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                headers,
            );
        }
    };
    let params = request
        .uri()
        .query()
        .filter(|query| query.len() <= CODE_LIMIT)
        .map(|query| {
            form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect::<std::collections::HashMap<_, _>>()
        })
        .unwrap_or_default();
    if params.contains_key("error") {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"gitlab_oauth_denied"}),
            headers,
        );
    }
    let (Some(state), Some(code)) = (params.get("state"), params.get("code")) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_gitlab_oauth_callback"}),
            headers,
        );
    };
    if !valid_state(state) || code.is_empty() || code.len() > CODE_LIMIT {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_gitlab_oauth_callback"}),
            headers,
        );
    }
    let pending = match claim_state(&storage, state, &auth).await {
        Ok(Some(pending)) => pending,
        Ok(None) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"invalid_or_expired_gitlab_oauth_state"}),
                headers,
            );
        }
        Err(error) => {
            tracing::warn!(%error, "GitLab OAuth state lookup failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                headers,
            );
        }
    };
    activate_authorization(&storage, &auth, state, code, &pending, headers).await
}

async fn activate_authorization(
    storage: &ProjectReads,
    auth: &RequestAuth,
    state: &str,
    code: &str,
    pending: &Value,
    headers: &HeaderMap,
) -> Response {
    let Some(redirect_uri) = pending
        .get("redirectUri")
        .and_then(Value::as_str)
        .filter(|uri| !uri.is_empty())
    else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_gitlab_oauth_state"}),
            headers,
        );
    };
    let Some(base_url) = pending.get("baseUrl").and_then(Value::as_str) else {
        return native_json(StatusCode::BAD_REQUEST, json!({"error":"invalid_gitlab_oauth_state"}), headers);
    };
    let mut token = match exchange_code(base_url, code, redirect_uri).await {
        Ok(token) => token,
        Err(error) => {
            tracing::warn!(%error, "GitLab OAuth token exchange failed");
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"gitlab_oauth_exchange_failed"}),
                headers,
            );
        }
    };
    token["redirectUri"] = json!(redirect_uri);
    let encrypted = match storage.sandbox_env_key.encrypt(&token) {
        Ok(value) => Json(Value::String(value)),
        Err(error) => {
            tracing::warn!(%error, "GitLab OAuth token encryption failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                headers,
            );
        }
    };
    match save_authorization(storage, auth, state, encrypted, base_url).await {
        Ok(true) => (),
        Ok(false) => return native_json(StatusCode::BAD_REQUEST,
            json!({"error":"invalid_or_expired_gitlab_oauth_state"}), headers),
        Err(error) => {
            tracing::warn!(%error, "GitLab OAuth credential save failed");
            return native_json(StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}), headers);
        }
    }
    redirect(headers, "/?gitlab=connected")
}

fn local_credential_operator(request: &Request) -> bool {
    use super::contract::principal::{ApiPrincipal, PrincipalKind};
    crate::connection_metadata::local_operator(request)
        && request.extensions().get::<ApiPrincipal>().is_none_or(|principal| {
            principal.org_id() == "local" && principal.user_id() == "local"
                && matches!(principal.kind(), PrincipalKind::Local)
        })
}

pub(super) async fn test_connection(storage: ProjectReads, request: Request) -> Response {
    let headers = request.headers();
    if !local_credential_operator(&request) || !super::request_gate::local_request(&request) {
        return native_json(StatusCode::FORBIDDEN, json!({"error":"forbidden"}), headers);
    }
    let client = match storage.live_gitlab_oauth("local").await {
        Ok(Some(client)) => client,
        Ok(None) => return native_json(StatusCode::NOT_FOUND, json!({"connected":false}), headers),
        Err(_) => return native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"connected":false}), headers),
    };
    if client.read_current_username().await.is_some_and(|username| !username.is_empty()) {
        native_json(StatusCode::OK, json!({"connected":true}), headers)
    } else {
        native_json(StatusCode::BAD_GATEWAY, json!({"connected":false}), headers)
    }
}

pub(super) async fn disconnect(storage: ProjectReads, request: Request) -> Response {
    let headers = request.headers();
    if !local_credential_operator(&request) || !super::request_gate::local_request(&request) {
        return native_json(StatusCode::FORBIDDEN, json!({"error":"forbidden"}), headers);
    }
    match revoke_authorization(&storage).await {
        Ok(()) => native_json(StatusCode::OK, json!({"connected":false}), headers),
        Err(_) => native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error":"gitlab_oauth_disconnect_failed"}), headers),
    }
}

async fn revoke_authorization(storage: &ProjectReads) -> Result<(), sqlx::Error> {
    let mut tx = storage.pool.begin().await?;
    sqlx::query("DELETE FROM oauth_login_sessions WHERE provider='gitlab' AND kind='authorization-code' AND org_id='local' AND user_id='local'")
        .execute(&mut *tx).await?;
    sqlx::query("DELETE FROM integration_connections WHERE integration_id='gitlab' AND org_id='local' AND user_id='local'")
        .execute(&mut *tx).await?;
    tx.commit().await
}

fn callback_auth(request: &Request) -> Result<RequestAuth, super::request_auth::RequestAuthError> {
    if !local_credential_operator(request) {
        return Err(super::request_auth::RequestAuthError::AuthRequired);
    }
    resolve_request_auth(request).or_else(|error| {
        if !request.headers().contains_key(axum::http::header::ORIGIN)
            && configured_redirect_uri(request).is_some()
        {
            return Ok(RequestAuth { org_id: "local".to_owned(), user_id: "local".to_owned(), project_id: None });
        }
        Err(error)
    })
}

struct OAuthClient {
    id: String,
    secret: String,
}

impl OAuthClient {
    fn configured() -> Option<Self> {
        Some(Self {
            id: nonempty_env("GITLAB_OAUTH_CLIENT_ID")?,
            secret: nonempty_env("GITLAB_OAUTH_CLIENT_SECRET")?,
        })
    }

    async fn exchange(
        &self,
        base_url: &str,
        grant: &[(&str, &str)],
    ) -> Result<Value, &'static str> {
        let endpoint = oauth_endpoint(base_url, "token").ok_or("invalid GitLab URL")?;
        let form = form_urlencoded::Serializer::new(String::new())
            .extend_pairs([("client_id", self.id.as_str()), ("client_secret", self.secret.as_str())])
            .extend_pairs(grant.iter().copied())
            .finish();
        let client = reqwest::Client::builder()
            .no_hickory_dns()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .map_err(|_| "GitLab OAuth HTTP client unavailable")?;
        let response = client
            .post(endpoint)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await
            .map_err(|_| "GitLab OAuth token request failed")?;
        if !response.status().is_success() {
            return Err("GitLab OAuth token request rejected");
        }
        decode_response(response).await
    }
}

async fn decode_response(mut response: reqwest::Response) -> Result<Value, &'static str> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "invalid GitLab OAuth response")? {
        if chunk.len() > 32 * 1024 - bytes.len() {
            return Err("GitLab OAuth token response exceeded the body limit");
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| "invalid GitLab OAuth response")?;
    let access_token = value.get("access_token").and_then(Value::as_str)
        .filter(|token| !token.is_empty() && token.len() <= 4096)
        .ok_or("missing GitLab OAuth access token")?;
    if value.get("token_type").and_then(Value::as_str)
        .is_some_and(|kind| !kind.eq_ignore_ascii_case("bearer"))
    {
        return Err("unsupported GitLab OAuth token type");
    }
    let expires_at = value.get("expires_in").and_then(Value::as_i64)
        .filter(|ttl| *ttl > 0)
        .and_then(|ttl| match value.get("created_at").and_then(Value::as_i64) {
            Some(created) => created.checked_add(ttl),
            None => Utc::now().timestamp().checked_add(ttl),
        })
        .filter(|expires| *expires > Utc::now().timestamp())
        .ok_or("invalid GitLab OAuth token expiry")?;
    let refresh_token = value.get("refresh_token").and_then(Value::as_str)
        .filter(|token| !token.is_empty() && token.len() <= 4096)
        .ok_or("missing GitLab OAuth refresh token")?;
    Ok(json!({"accessToken":access_token,"refreshToken":refresh_token,"expiresAt":expires_at}))
}

async fn exchange_code(base_url: &str, code: &str, redirect_uri: &str) -> Result<Value, &'static str> {
    let oauth = OAuthClient::configured().ok_or("GitLab OAuth is not configured")?;
    oauth.exchange(base_url, &[
        ("code", code),
        ("grant_type", "authorization_code"),
        ("redirect_uri", redirect_uri),
    ]).await
}

#[derive(sqlx::FromRow)]
struct StoredCredential {
    id: Uuid,
    data: Json<Value>,
    metadata: Json<Value>,
}

impl StoredCredential {
    fn decrypt(self, storage: &ProjectReads) -> Result<OAuthCredential, sqlx::Error> {
        let data = read_secret(&storage.sandbox_env_key, self.data.0)
            .map_err(|_| protocol("GitLab OAuth credential could not be decrypted"))?.value;
        let base = self.metadata.get("host").and_then(Value::as_str)
            .and_then(super::gitlab::validated_base_url)
            .ok_or_else(|| protocol("stored GitLab OAuth instance is invalid"))?;
        Ok(OAuthCredential { id: self.id, base: base.into(), data })
    }
}

struct OAuthCredential {
    id: Uuid,
    base: String,
    data: Value,
}

impl OAuthCredential {
    fn usable(&self) -> bool {
        self.data.get("expiresAt").and_then(Value::as_i64)
            .is_some_and(|expiry| expiry > Utc::now().timestamp())
    }

    fn client(&self) -> Result<Arc<DirectGitLab>, sqlx::Error> {
        let token = self.data.get("accessToken").and_then(Value::as_str)
            .ok_or_else(|| protocol("stored GitLab OAuth access token is invalid"))?;
        DirectGitLab::with_oauth(&self.base, token)
            .map(|client| Arc::new(client.bind_oauth(self.id)))
            .map_err(|_| protocol("stored GitLab OAuth credential is invalid"))
    }
}

const ACTIVE_CREDENTIAL: &str = "SELECT id, data, metadata FROM integration_connections \
    WHERE integration_id = 'gitlab' AND org_id = $1 AND user_id = 'local'";
const PROJECT_CONNECTION: &str = "SELECT i.provider_metadata->>'host', \
    i.provider_metadata->>'oauthConnectionId', i.external_id \
    FROM factory_project_source_control_connections c \
    JOIN projects p ON p.id::text = c.factory_project_id AND p.org_id = $1 \
    JOIN source_control_installations i ON i.id::text = c.installation_id \
      AND i.org_id = $1 AND i.integration_id = 'gitlab' \
    WHERE p.id = $2 AND c.id = $3 AND c.integration_id = 'gitlab'";

impl ProjectReads {
    pub(crate) async fn live_gitlab(&self, org: &str) -> Result<Option<Arc<DirectGitLab>>, sqlx::Error> {
        if org != "local" {
            return Ok(None);
        }
        if let Some(client) = &self.gitlab {
            return Ok(Some(Arc::clone(client)));
        }
        self.live_gitlab_oauth(org).await
    }

    async fn live_gitlab_oauth(&self, org: &str) -> Result<Option<Arc<DirectGitLab>>, sqlx::Error> {
        let row = sqlx::query_as::<_, StoredCredential>(ACTIVE_CREDENTIAL)
            .bind(org).fetch_optional(&self.pool).await?;
        resolve_credential(self, org, row, None).await
    }

    pub(crate) async fn gitlab_for(
        &self,
        org: &str,
        project: &str,
        connection: &str,
    ) -> Result<Option<Arc<DirectGitLab>>, sqlx::Error> {
        if org != "local" {
            return Ok(None);
        }
        let (Ok(project), Ok(connection)) = (Uuid::parse_str(project), Uuid::parse_str(connection)) else {
            return Ok(None);
        };
        let Some((Some(host), oauth_id, external_id)) =
            sqlx::query_as::<_, (Option<String>, Option<String>, String)>(PROJECT_CONNECTION)
                .bind(org).bind(project).bind(connection).fetch_optional(&self.pool).await?
        else {
            return Ok(None);
        };
        let client = if let Some(oauth_id) = oauth_id {
            let id = Uuid::parse_str(&oauth_id)
                .map_err(|_| protocol("stored GitLab OAuth binding is invalid"))?;
            if external_id.strip_prefix("oauth:").and_then(|value| Uuid::parse_str(value).ok()) != Some(id) {
                return Ok(None);
            }
            let row = sqlx::query_as::<_, StoredCredential>(ACTIVE_BY_ID)
                .bind(org).bind(id).fetch_optional(&self.pool).await?;
            resolve_credential(self, org, row, None).await?
        } else {
            self.gitlab.as_ref()
                .filter(|client| client.oauth_connection_id().is_none() && !external_id.starts_with("oauth:"))
                .cloned()
        };
        Ok(client.filter(|client| client.serves(&host)))
    }
}

const ACTIVE_BY_ID: &str = "SELECT id, data, metadata FROM integration_connections \
    WHERE integration_id = 'gitlab' AND org_id = $1 AND user_id = 'local' AND id = $2";
const LOCK_ACTIVE_BY_ID: &str = "SELECT id, data, metadata FROM integration_connections \
    WHERE integration_id = 'gitlab' AND org_id = $1 AND user_id = 'local' AND id = $2 FOR UPDATE";

async fn resolve_credential(
    storage: &ProjectReads,
    org: &str,
    row: Option<StoredCredential>,
    oauth: Option<&OAuthClient>,
) -> Result<Option<Arc<DirectGitLab>>, sqlx::Error> {
    let Some(row) = row else { return Ok(None) };
    let credential = row.decrypt(storage)?;
    if credential.usable() {
        return credential.client().map(Some);
    }
    refresh_credential(storage, org, credential.id, oauth).await
}

async fn refresh_credential(
    storage: &ProjectReads,
    org: &str,
    id: Uuid,
    oauth: Option<&OAuthClient>,
) -> Result<Option<Arc<DirectGitLab>>, sqlx::Error> {
    let mut tx = storage.pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '16s'").execute(&mut *tx).await?;
    let Some(row) = sqlx::query_as::<_, StoredCredential>(LOCK_ACTIVE_BY_ID)
        .bind(org).bind(id).fetch_optional(&mut *tx).await?
    else {
        tx.commit().await?;
        return Ok(None);
    };
    let mut credential = row.decrypt(storage)?;
    if !credential.usable() {
        let configured;
        let oauth = match oauth {
            Some(oauth) => oauth,
            None => {
                configured = OAuthClient::configured().ok_or_else(|| protocol("GitLab OAuth is not configured"))?;
                &configured
            }
        };
        let refresh_token = credential.data.get("refreshToken").and_then(Value::as_str)
            .filter(|token| !token.is_empty() && token.len() <= 4096)
            .ok_or_else(|| protocol("stored GitLab OAuth refresh token is invalid"))?;
        let redirect_uri = credential.data.get("redirectUri").and_then(Value::as_str);
        let grant = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("redirect_uri", redirect_uri.unwrap_or_default()),
        ];
        let grant = if redirect_uri.is_some() { &grant[..] } else { &grant[..2] };
        let mut next = oauth.exchange(&credential.base, grant).await.map_err(protocol)?;
        if let Some(redirect_uri) = credential.data.get("redirectUri") {
            next["redirectUri"] = redirect_uri.clone();
        }
        store_refresh(storage, &mut tx, id, &next).await?;
        credential.data = next;
    }
    tx.commit().await?;
    credential.client().map(Some)
}

async fn store_refresh(
    storage: &ProjectReads,
    tx: &mut sqlx::PgTransaction<'_>,
    id: Uuid,
    data: &Value,
) -> Result<(), sqlx::Error> {
    let encrypted = storage.sandbox_env_key.encrypt(data)
        .map_err(|_| protocol("GitLab OAuth credential could not be encrypted"))?;
    sqlx::query("UPDATE integration_connections SET data = $1, updated_at = now() WHERE id = $2")
        .bind(Json(Value::String(encrypted))).bind(id).execute(&mut **tx).await?;
    Ok(())
}

fn protocol(message: &'static str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned())
}

async fn claim_state(
    storage: &ProjectReads,
    state: &str,
    auth: &RequestAuth,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query_scalar::<_, Json<Value>>("UPDATE oauth_login_sessions SET next_poll_at=now() WHERE session_id=$1 AND org_id=$2 AND user_id=$3 AND provider='gitlab' AND kind='authorization-code' AND expires_at > now() AND next_poll_at IS NULL RETURNING pending")
        .bind(state).bind(&auth.org_id).bind(&auth.user_id).fetch_optional(&storage.pool).await?;
    Ok(row.map(|Json(value)| value))
}

async fn save_authorization(
    storage: &ProjectReads,
    auth: &RequestAuth,
    state: &str,
    encrypted: Json<Value>,
    base_url: &str,
) -> Result<bool, sqlx::Error> {
    let saved = sqlx::query(
        "WITH claimed AS (DELETE FROM oauth_login_sessions WHERE session_id=$1 AND org_id=$2 AND user_id=$3 AND provider='gitlab' AND kind='authorization-code' AND expires_at > now() AND next_poll_at IS NOT NULL RETURNING org_id,user_id)
         INSERT INTO integration_connections (id,integration_id,org_id,user_id,data,metadata,created_at,updated_at)
         SELECT gen_random_uuid(),'gitlab',org_id,user_id,$4,$5,now(),now() FROM claimed
         ON CONFLICT (integration_id,org_id) DO UPDATE SET id=EXCLUDED.id,user_id=EXCLUDED.user_id,data=EXCLUDED.data,metadata=EXCLUDED.metadata,updated_at=now()",
    )
    .bind(state).bind(&auth.org_id).bind(&auth.user_id).bind(encrypted)
    .bind(Json(json!({"provider":"gitlab","host":base_url})))
    .execute(&storage.pool).await?;
    Ok(saved.rows_affected() == 1)
}

fn valid_state(state: &str) -> bool {
    state.len() == 36
        && state
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
}

fn gitlab_base_url() -> String {
    nonempty_env("GITLAB_BASE_URL").unwrap_or_else(|| "https://gitlab.com".to_owned())
}

fn configured_redirect_uri(request: &Request) -> Option<String> {
    let host = request.headers().get("host")?.to_str().ok()?;
    let authority = host.parse::<axum::http::uri::Authority>().ok()?;
    if !matches!(authority.host(), "localhost" | "127.0.0.1" | "[::1]") || host.contains('@') {
        return None;
    }
    Some(format!("http://{host}/auth/gitlab/callback"))
}

fn oauth_endpoint(base_url: &str, resource: &str) -> Option<url::Url> {
    let mut url = super::gitlab::validated_base_url(base_url)?;
    url.set_query(None);
    url.set_fragment(None);
    url.path_segments_mut().ok()?.pop_if_empty().extend(["oauth", resource]);
    Some(url)
}

fn nonempty_env(name: &str) -> Option<String> {
    crate::launch_environment::var(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn redirect(headers: &HeaderMap, location: &str) -> Response {
    let mut response = Response::new(axum::body::Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(location) = location.parse() {
        response
            .headers_mut()
            .insert(axum::http::header::LOCATION, location);
    }
    super::add_cors(headers, response.headers_mut());
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    const FIRST: &str = "72000000-0000-4000-8000-000000000001";
    const REDIRECT: &str = "http://localhost/auth/gitlab/callback";

    async fn rotate(
        State(calls): State<Arc<AtomicUsize>>,
        headers: HeaderMap,
        body: String,
    ) -> (StatusCode, axum::Json<Value>) {
        let form: std::collections::BTreeMap<_, _> = form_urlencoded::parse(body.as_bytes()).collect();
        let expected: std::collections::BTreeMap<std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>> = std::collections::BTreeMap::from([
            ("client_id".into(), "fixture-client".into()),
            ("client_secret".into(), "fixture-secret".into()),
            ("grant_type".into(), "refresh_token".into()),
            ("refresh_token".into(), "fixture-refresh-old".into()),
            ("redirect_uri".into(), REDIRECT.into()),
        ]);
        if headers.get(axum::http::header::CONTENT_TYPE).and_then(|value| value.to_str().ok())
            != Some("application/x-www-form-urlencoded") || form != expected
            || calls.fetch_add(1, Ordering::SeqCst) != 0
        {
            return (StatusCode::BAD_REQUEST, axum::Json(json!({})));
        }
        (StatusCode::OK, axum::Json(json!({
            "access_token":"fixture-access-new", "refresh_token":"fixture-refresh-new",
            "expires_in":3600, "token_type":"Bearer"
        })))
    }

    struct AbortServer(tokio::task::AbortHandle);

    impl Drop for AbortServer {
        fn drop(&mut self) { self.0.abort(); }
    }

    async fn account(headers: HeaderMap) -> (StatusCode, axum::Json<Value>) {
        if headers.get(axum::http::header::AUTHORIZATION).and_then(|value| value.to_str().ok())
            == Some("Bearer fixture-access-new")
        {
            return (StatusCode::OK, axum::Json(json!({"username":"approved-account"})));
        }
        (StatusCode::UNAUTHORIZED, axum::Json(json!({})))
    }

    #[tokio::test]
    async fn concurrent_gitlab_resolvers_refresh_once_and_use_the_rotated_token() -> TestResult {
        let fixture = crate::units::observability_traces::delta_tests::fixture().await?;
        let storage = crate::units::agent_controller::test_support::storage_at(&fixture.url);
        let id = Uuid::parse_str(FIRST)?;
        let calls = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let app = axum::Router::new().route("/oauth/token", axum::routing::post(rotate))
            .route("/api/v4/user", axum::routing::get(account)).with_state(Arc::clone(&calls));
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        let _abort = AbortServer(task.abort_handle());
        let data = storage.sandbox_env_key.encrypt(&json!({ "accessToken":"fixture-access-old",
            "refreshToken":"fixture-refresh-old", "redirectUri":REDIRECT, "expiresAt":0 }))?;
        sqlx::query("INSERT INTO integration_connections (id, integration_id, org_id, user_id, data, metadata, created_at, updated_at) VALUES ($1, 'gitlab', 'local', 'local', $2, $3, now(), now())")
            .bind(id).bind(Json(Value::String(data))).bind(Json(json!({"host":base})))
            .execute(&storage.pool).await?;
        let oauth = OAuthClient { id: "fixture-client".into(), secret: "fixture-secret".into() };
        let resolve = || async {
            let row = sqlx::query_as::<_, StoredCredential>(ACTIVE_BY_ID)
                .bind("local").bind(id).fetch_optional(&storage.pool).await?;
            resolve_credential(&storage, "local", row, Some(&oauth)).await
        };
        let (first, second) = tokio::try_join!(resolve(), resolve())?;
        for client in [first, second] {
            let client = client.ok_or("refresh failed to return a GitLab client")?;
            assert_eq!(client.read_current_username().await.as_deref(), Some("approved-account"));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let stored = sqlx::query_as::<_, StoredCredential>(ACTIVE_BY_ID)
            .bind("local").bind(id).fetch_one(&storage.pool).await?.decrypt(&storage)?;
        assert!(stored.usable());
        assert!(stored.data["refreshToken"] == "fixture-refresh-new");
        Ok(())
    }
}
