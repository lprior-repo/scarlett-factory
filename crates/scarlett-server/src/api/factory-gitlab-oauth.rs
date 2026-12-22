use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{Duration, Utc};
use serde_json::{Value, json};
use sqlx::types::Json;

use super::factory_oauth_random::random_uuid;
use super::factory_request_auth::{RequestAuth, resolve_request_auth};
use super::factory_sandbox_env_input::factory_secret_read::{ReadError, read_secret};
use super::{ProjectReads, native_json};

const SESSION_TTL_MINUTES: i64 = 10;
const CODE_LIMIT: usize = 64 * 1024;

pub(super) async fn connect(storage: ProjectReads, request: Request) -> Response {
    let headers = request.headers();
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                headers,
            );
        }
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
    let state = random_uuid();
    let inserted = sqlx::query(
        "INSERT INTO oauth_login_sessions (session_id, org_id, user_id, provider, kind, credential_scope, pending, expires_at, next_poll_at, created_at) VALUES ($1, $2, $3, 'gitlab', 'authorization-code', NULL, $4, $5, NULL, now())",
    )
    .bind(&state)
    .bind(&auth.org_id)
    .bind(&auth.user_id)
    .bind(Json(json!({"redirectUri": redirect_uri, "baseUrl": gitlab_base_url()})))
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
    let Some(endpoint) = oauth_endpoint("oauth/authorize") else {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"gitlab_oauth_not_configured"}),
            headers,
        );
    };
    let Ok(mut url) = url::Url::parse(&endpoint) else {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"gitlab_oauth_not_configured"}),
            headers,
        );
    };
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
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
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
    let pending = match consume_state(&storage, state, &auth).await {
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
    let token = match exchange_code(code, redirect_uri).await {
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
    let saved = sqlx::query(
        "INSERT INTO integration_connections (id, integration_id, org_id, user_id, data, metadata, created_at, updated_at) VALUES (gen_random_uuid(), 'gitlab', $1, $2, $3, $4, now(), now()) ON CONFLICT (integration_id, org_id) DO UPDATE SET user_id=EXCLUDED.user_id, data=EXCLUDED.data, metadata=EXCLUDED.metadata, updated_at=now()",
    )
    .bind(&auth.org_id)
    .bind(&auth.user_id)
    .bind(encrypted)
    .bind(Json(json!({"provider":"gitlab","host":pending.get("baseUrl").cloned().unwrap_or_else(|| json!("https://gitlab.com"))})))
    .execute(&storage.pool)
    .await;
    if let Err(error) = saved {
        tracing::warn!(%error, "GitLab OAuth credential save failed");
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal Server Error"}),
            headers,
        );
    }
    redirect(headers, "/?gitlab=connected")
}

async fn exchange_code(code: &str, redirect_uri: &str) -> Result<Value, &'static str> {
    let client_id = nonempty_env("GITLAB_OAUTH_CLIENT_ID").ok_or("missing client id")?;
    let client_secret =
        nonempty_env("GITLAB_OAUTH_CLIENT_SECRET").ok_or("missing client secret")?;
    let endpoint = oauth_endpoint("oauth/token").ok_or("invalid GitLab URL")?;
    let client = rig_reqwest::reqwest::Client::builder()
        .no_proxy()
        .redirect(rig_reqwest::reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|_| "HTTP client unavailable")?;
    let form = form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("client_id", client_id.as_str()),
            ("client_secret", client_secret.as_str()),
            ("code", code),
            ("grant_type", "authorization_code"),
            ("redirect_uri", redirect_uri),
        ])
        .finish();
    let response = client
        .post(endpoint)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form)
        .send()
        .await
        .map_err(|_| "token exchange request failed")?;
    if !response.status().is_success() {
        return Err("token exchange rejected");
    }
    let value = response
        .json::<Value>()
        .await
        .map_err(|_| "invalid token response")?;
    let access_token = value
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty() && token.len() <= 4096)
        .ok_or("missing access token")?;
    if value
        .get("token_type")
        .and_then(Value::as_str)
        .is_some_and(|kind| !kind.eq_ignore_ascii_case("bearer"))
    {
        return Err("unsupported token type");
    }
    Ok(
        json!({"accessToken":access_token,"refreshToken":value.get("refresh_token").and_then(Value::as_str),"expiresAt":value.get("created_at").and_then(Value::as_i64).zip(value.get("expires_in").and_then(Value::as_i64)).and_then(|(created,ttl)| created.checked_add(ttl)),"scope":value.get("scope").and_then(Value::as_str)}),
    )
}

pub(crate) async fn load_access_token(
    pool: &sqlx::PgPool,
    key: &super::SandboxEnvKey,
) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query_as::<_, (Json<Value>,)>("SELECT data FROM integration_connections WHERE integration_id='gitlab' AND org_id='local' AND user_id='local' ORDER BY updated_at DESC LIMIT 1").fetch_optional(pool).await?;
    let Some((Json(data),)) = row else {
        return Ok(None);
    };
    let decoded = read_secret(key, data)
        .map_err(|error| sqlx::Error::Protocol(secret_read_error_message(&error)))?
        .value;
    Ok(decoded
        .get("accessToken")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .map(str::to_owned))
}

fn secret_read_error_message(error: &ReadError) -> String {
    error.message().into_owned()
}

async fn consume_state(
    storage: &ProjectReads,
    state: &str,
    auth: &RequestAuth,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query_as::<_, (Json<Value>,)>("DELETE FROM oauth_login_sessions WHERE session_id=$1 AND org_id=$2 AND user_id=$3 AND provider='gitlab' AND kind='authorization-code' AND expires_at > now() RETURNING pending")
        .bind(state).bind(&auth.org_id).bind(&auth.user_id).fetch_optional(&storage.pool).await?;
    Ok(row.map(|(Json(value),)| value))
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

fn oauth_endpoint(resource: &str) -> Option<String> {
    let mut url = url::Url::parse(&gitlab_base_url()).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .extend(resource.split('/'));
    Some(url.to_string())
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
