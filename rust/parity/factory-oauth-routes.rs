//! Web OAuth sign-in routes for model providers (`routes/oauth.js`).
//!
//! Only loopback requests reach these handlers: `resolveCredentialContext` answers `401 unauthorized`
//! for anything else, as the custom-provider routes do. The loopback local user is a tenant
//! (`LocalFactoryAuth`), so flows persist in `oauth_login_sessions`. Providers whose flows are not
//! native yet keep the pre-existing not-found fallback.

use std::sync::Arc;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{
    Path, Query, Request, State,
    rejection::{PathRejection, QueryRejection},
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::factory_catalog_routes::CustomProviders;
use super::factory_custom_providers::unauthorized;
use super::factory_model_credential_write::{self, Tenant};
use super::factory_model_projection::get_auth_provider_id;
use super::factory_oauth_complete;
use super::factory_oauth_random::{pkce, random_uuid};
use super::factory_oauth_sessions::{self, LoginSession, NewLoginSession, Owner};
use super::factory_request_auth::{RequestAuth, resolve_request_auth};
use super::{Original, ProjectReads, native_json};

/// `PASTE_CODE_TTL_MS`: Anthropic gives no explicit expiry.
const PASTE_CODE_TTL_MS: i64 = 600_000;
const BODY_LIMIT: usize = 4_718_592;
const ANTHROPIC: &str = "anthropic";
/// Providers whose web flows are still served by the fallback.
const PENDING_FLOW_PROVIDERS: [&str; 2] = ["openai", "xai"];
const PASTE_CODE: &str = "paste-code";
const ANTHROPIC_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
const REDIRECT_URI: &str = "https://console.anthropic.com/oauth/code/callback";
const SCOPES: &str = "org:create_api_key user:profile user:inference";
const PASTE_INSTRUCTIONS: &str =
    "Open the link, authorize, then paste the code shown on the final page.";
const CREDENTIALS_UNAVAILABLE_MESSAGE: &str = "Provider credentials are unavailable. The app database is not configured or failed to start. The server log line \"[factory] model credential storage is unavailable\" has the cause.";
const SECRET_KEY_MISMATCH_MESSAGE: &str = "Provider credentials are unavailable. Factory needs its encryption key. This deployment is using a different one than before. Set FACTORY_CREDENTIAL_ENCRYPTION_KEY and redeploy.";

/// `readJsonBody`: any unreadable or non-object body reads as `{}`.
async fn read_json_body(body: axum::body::Body) -> Value {
    match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) if value.is_object() => value,
            _ => json!({}),
        },
        Err(_) => json!({}),
    }
}

fn anthropic_authorize_url(challenge: &str, verifier: &str) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("code", "true")
        .append_pair("client_id", ANTHROPIC_CLIENT_ID)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", REDIRECT_URI)
        .append_pair("scope", SCOPES)
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", verifier)
        .finish();
    format!("{AUTHORIZE_URL}?{query}")
}

/// `resolveCredentialContext`: the caller, resolved before any await so the request is not held
/// across one.
fn caller(request: &Request) -> Result<RequestAuth, Response> {
    resolve_request_auth(request).map_err(|_| unauthorized(request))
}

/// `getTenantCredentialsStorage`: the credential domain must be ready before the caller's tenant
/// is used.
async fn credentials_gate(custom: &CustomProviders, headers: &HeaderMap) -> Result<(), Response> {
    if custom.credentials_ready().await {
        Ok(())
    } else {
        let message = if custom.credentials_key_mismatch() {
            SECRET_KEY_MISMATCH_MESSAGE
        } else {
            CREDENTIALS_UNAVAILABLE_MESSAGE
        };
        Err(native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "error": "credentials_unavailable",
                "message": message,
            }),
            headers,
        ))
    }
}

/// `loadOwnedSession`: a flow is visible only to the org, user and provider that started it.
async fn owned_session(
    pool: &PgPool,
    auth: &RequestAuth,
    provider: &str,
    session_id: &str,
) -> Result<Option<LoginSession>, sqlx::Error> {
    let session = factory_oauth_sessions::get(pool, session_id, Utc::now()).await?;
    Ok(session.filter(|session| {
        session.org_id == auth.org_id
            && session.user_id == auth.user_id
            && session.provider == provider
    }))
}

fn internal_error(headers: &HeaderMap, error: impl std::fmt::Display) -> Response {
    tracing::warn!(%error, "oauth login session storage failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal Server Error"}),
        headers,
    )
}

/// `POST /web/config/providers/:provider/oauth/start`.
pub(super) async fn start(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(custom): Extension<Arc<CustomProviders>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let provider = match path {
        Ok(Path(provider)) if !PENDING_FLOW_PROVIDERS.contains(&provider.as_str()) => provider,
        _ => {
            return super::factory_web_not_found::handle(
                State(original),
                Extension(storage),
                request,
            )
            .await;
        }
    };
    let auth = match caller(&request) {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    if let Err(response) = credentials_gate(&custom, request.headers()).await {
        return response;
    }
    if provider != ANTHROPIC {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({
                "error": "oauth_not_supported",
                "message": "Provider does not support web sign-in",
            }),
            request.headers(),
        );
    }
    let (parts, body) = request.into_parts();
    let body = read_json_body(body).await;
    if let Some(mode) = body
        .get("mode")
        .and_then(Value::as_str)
        .filter(|mode| *mode != PASTE_CODE)
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "invalid_mode",
                "message": format!("Unsupported mode for {provider}: {mode}"),
            }),
            &parts.headers,
        );
    }
    // `LocalFactoryAuth` makes the loopback user an organization admin, so the org-scope
    // admin gate never refuses here. The org scope is still recorded as requested.
    let credential_scope =
        (body.get("scope").and_then(Value::as_str) == Some("org")).then_some("org");
    let (verifier, challenge) = pkce();
    let session_id = random_uuid();
    let expires_at = Utc::now() + Duration::milliseconds(PASTE_CODE_TTL_MS);
    let pending = json!({ "verifier": verifier });
    let created = factory_oauth_sessions::create(
        &storage.pool,
        NewLoginSession {
            session_id: &session_id,
            org_id: &auth.org_id,
            user_id: &auth.user_id,
            provider: ANTHROPIC,
            kind: PASTE_CODE,
            credential_scope,
            pending: &pending,
            expires_at,
            next_poll_at: None,
        },
    )
    .await;
    if let Err(error) = created {
        tracing::warn!(%error, "oauth login session insert failed");
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Internal Server Error"}),
            &parts.headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({
            "sessionId": session_id,
            "kind": PASTE_CODE,
            "url": anthropic_authorize_url(&challenge, &verifier),
            "instructions": PASTE_INSTRUCTIONS,
            "expiresAt": expires_at.timestamp_millis(),
        }),
        &parts.headers,
    )
}

/// `DELETE /web/config/providers/:provider/oauth/session/:sessionId`.
pub(super) async fn cancel_session(
    Extension(storage): Extension<ProjectReads>,
    Extension(custom): Extension<Arc<CustomProviders>>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    let auth = match caller(&request) {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    if let Err(response) = credentials_gate(&custom, request.headers()).await {
        return response;
    }
    // A parameter that is not valid UTF-8 names no stored session, so the answer is the same.
    if let Ok(Path((provider, session_id))) = path {
        match owned_session(&storage.pool, &auth, &provider, &session_id).await {
            Ok(Some(_)) => {
                if let Err(error) = factory_oauth_sessions::delete(&storage.pool, &session_id).await
                {
                    return internal_error(request.headers(), error);
                }
            }
            Ok(None) => {}
            Err(error) => return internal_error(request.headers(), error),
        }
    }
    native_json(StatusCode::OK, json!({"ok": true}), request.headers())
}

#[derive(Deserialize)]
pub(super) struct ScopeQuery {
    scope: Option<String>,
}

/// `POST /web/config/providers/:provider/oauth/complete`: exchange the pasted code and store the
/// credential for the tenant the flow was started for.
pub(super) async fn complete(
    Extension(storage): Extension<ProjectReads>,
    Extension(custom): Extension<Arc<CustomProviders>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let auth = match caller(&request) {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    if let Err(response) = credentials_gate(&custom, request.headers()).await {
        return response;
    }
    let provider = match path {
        Ok(Path(provider)) if provider == ANTHROPIC => provider,
        _ => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": "oauth_not_supported"}),
                request.headers(),
            );
        }
    };
    let (parts, body) = request.into_parts();
    let body = read_json_body(body).await;
    let session_id = body
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let code = body
        .get("code")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if session_id.is_empty() || code.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Missing required fields: sessionId, code"}),
            &parts.headers,
        );
    }
    let session = match owned_session(&storage.pool, &auth, &provider, session_id).await {
        Ok(Some(session)) => session,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": "session_not_found"}),
                &parts.headers,
            );
        }
        Err(error) => return internal_error(&parts.headers, error),
    };
    if session.kind != PASTE_CODE {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "wrong_session_kind"}),
            &parts.headers,
        );
    }
    let now = Utc::now();
    let owner = Owner {
        org_id: &session.org_id,
        user_id: &session.user_id,
        provider: ANTHROPIC,
        kind: PASTE_CODE,
    };
    let claimed = match factory_oauth_sessions::claim(&storage.pool, session_id, owner, now).await {
        Ok(Some(claimed)) => claimed,
        Ok(None) => {
            return native_json(
                StatusCode::CONFLICT,
                json!({"error": "oauth_in_progress"}),
                &parts.headers,
            );
        }
        Err(error) => return internal_error(&parts.headers, error),
    };
    let verifier = claimed
        .pending
        .get("verifier")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let credentials =
        match factory_oauth_complete::complete_anthropic(code, verifier, now.timestamp_millis())
            .await
        {
            Ok(credentials) => credentials,
            Err(message) => {
                // `touchLoginSession(nextPollAt: null)`: a failed exchange reopens the poll gate.
                if let Err(error) =
                    factory_oauth_sessions::set_next_poll_at(&storage.pool, session_id, None).await
                {
                    return internal_error(&parts.headers, error);
                }
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error": message}),
                    &parts.headers,
                );
            }
        };
    // `{ type: "oauth", ...credentials }`: the exchanged fields may not override the type.
    let mut credential = Map::new();
    credential.insert("type".to_owned(), json!("oauth"));
    credential.extend(credentials);
    let org_id: &str = &auth.org_id;
    let user_id: &str = &auth.user_id;
    let tenant = Tenant {
        org_id,
        user_id: (session.credential_scope.as_deref() != Some("org")).then_some(user_id),
    };
    if let Err(error) = factory_model_credential_write::set_credential(
        &storage.pool,
        custom.secret_key(),
        tenant,
        get_auth_provider_id(&provider),
        "oauth",
        &Value::Object(credential),
    )
    .await
    {
        return internal_error(&parts.headers, error);
    }
    if let Err(error) = factory_oauth_sessions::delete(&storage.pool, session_id).await {
        return internal_error(&parts.headers, error);
    }
    native_json(
        StatusCode::OK,
        json!({"status": "complete", "ok": true}),
        &parts.headers,
    )
}

/// `DELETE /web/config/providers/:provider/oauth`: remove the caller's sign-in for the provider,
/// or the org-wide one with `?scope=org`.
pub(super) async fn delete_oauth(
    Extension(storage): Extension<ProjectReads>,
    Extension(custom): Extension<Arc<CustomProviders>>,
    path: Result<Path<String>, PathRejection>,
    query: Result<Query<ScopeQuery>, QueryRejection>,
    request: Request,
) -> Response {
    let auth = match caller(&request) {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    if let Err(response) = credentials_gate(&custom, request.headers()).await {
        return response;
    }
    let org_scope = query
        .ok()
        .and_then(|Query(query)| query.scope)
        .is_some_and(|scope| scope == "org");
    // A parameter that is not valid UTF-8 names no stored credential, so the answer is the same.
    if let Ok(Path(provider)) = path {
        let org_id: &str = &auth.org_id;
        let user_id: &str = &auth.user_id;
        let tenant = Tenant {
            org_id,
            user_id: (!org_scope).then_some(user_id),
        };
        if let Err(error) = factory_model_credential_write::remove_credential(
            &storage.pool,
            tenant,
            get_auth_provider_id(&provider),
        )
        .await
        {
            return internal_error(request.headers(), error);
        }
    }
    native_json(StatusCode::OK, json!({"ok": true}), request.headers())
}
