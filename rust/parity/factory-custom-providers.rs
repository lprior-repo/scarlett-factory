//! Scoped settings and connection checks for Scarlett's local Factory.

use std::borrow::Cow;

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_catalog_custom_reads::url_problem;
use super::factory_sandbox_env_input::{DecryptError, EncryptError, SecretKey};
use super::{ProjectReads, native_json};

#[path = "factory-custom-provider-check-client.rs"]
mod check_client;
#[path = "factory-custom-provider-check-route.rs"]
mod check_route;
#[path = "factory-custom-provider-diagnostics.rs"]
mod diagnostics;
#[path = "factory-custom-provider-draft.rs"]
mod draft;
#[path = "factory-custom-provider-save.rs"]
mod persist;

pub(super) use check_route::check;

use draft::{AuthScheme, Header, Refusal, Saved};

const BODY_LIMIT: usize = 4_718_592;

// The pinned registry in the disconnected, local v1 profile. Dynamic gateway
// and original-controller modes are not served by the native write route.
const BUILT_IN_PROVIDERS: &str = include_str!("models-dev-provider-ids.txt");

fn reserved_id(id: &str) -> bool {
    matches!(
        id,
        "amazon-bedrock"
            | "constructor"
            | "github-copilot"
            | "google-vertex"
            | "kimi-for-coding"
            | "mastra"
            | "mastra-gateway"
            | "mastracode"
            | "openai-codex"
    ) || BUILT_IN_PROVIDERS.lines().any(|built_in| built_in == id)
}

pub(super) fn hosted_on_platform() -> bool {
    std::env::var("MASTRA_DEPLOYMENT_ID").is_ok_and(|id| !id.trim().is_empty())
}

/// No Factory user exists for a non-loopback request, so the original's context lookup answers 401.
pub(super) fn unauthorized(request: &Request) -> Response {
    native_json(
        StatusCode::UNAUTHORIZED,
        json!({"error": "unauthorized"}),
        request.headers(),
    )
}

pub(super) async fn save(
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if !super::factory_request_gate::local_request(&request) {
        return unauthorized(&request);
    }
    let key = &storage.sandbox_env_key;
    let (parts, body) = request.into_parts();
    let reply = |status, value| native_json(status, value, &parts.headers);
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return reply(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "Request body too large"}),
        );
    };
    let Ok(body) = serde_json::from_slice(&bytes) else {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid JSON body"}),
        );
    };
    let draft = match draft::parse(&body) {
        Ok(draft) => draft,
        Err(error) => return reply(StatusCode::BAD_REQUEST, error.body()),
    };
    if let Some(problem) = url_problem(draft.connection.url, hosted_on_platform()) {
        return reply(
            StatusCode::BAD_REQUEST,
            json!({"error": "custom_endpoint_url_refused", "message": problem}),
        );
    }
    if reserved_id(&draft.id) {
        return reply(
            StatusCode::CONFLICT,
            json!({
                "error": "provider_name_taken",
                "message": format!("\"{}\" is reserved for a built-in provider. Choose another name.", draft.name),
            }),
        );
    }
    let verified = if draft.check {
        let client = &storage.provider_check_client;
        match check_route::verify_save(client, &storage.pool, key, &draft).await {
            Ok(verified) => Some(verified),
            Err(error) => return error.response(&parts.headers),
        }
    } else {
        None
    };
    write_response(
        persist::write(&storage.pool, key, draft, verified).await,
        key,
        &parts.headers,
    )
}

fn write_response(
    result: Result<ProviderRow, persist::SaveError>,
    key: &SecretKey,
    headers: &axum::http::HeaderMap,
) -> Response {
    let reply = |status, value| native_json(status, value, headers);
    match result {
        Ok(saved) => match saved.settings(key) {
            Ok(provider) => reply(StatusCode::OK, json!({"ok": true, "provider": provider})),
            Err(error) => reply(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": error.to_string()}),
            ),
        },
        Err(error) => save_error(error, headers),
    }
}

fn save_error(error: persist::SaveError, headers: &axum::http::HeaderMap) -> Response {
    let (status, value) = match error {
        persist::SaveError::Refused(refusal) => refusal.body(),
        persist::SaveError::Secret(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": error.to_string()}),
        ),
        persist::SaveError::Storage(error) => return storage_error(&error, headers),
    };
    native_json(status, value, headers)
}

pub(super) async fn remove(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if !super::factory_request_gate::local_request(&request) {
        return unauthorized(&request);
    }
    // Hono keeps a parameter that is not valid percent-encoded UTF-8 as its raw text.
    let id = match path {
        Ok(Path(id)) => id,
        Err(_) => request
            .uri()
            .path()
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned(),
    };
    let scope = form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
        .find(|(name, _)| name == "scope")
        .map(|(_, value)| value);
    let deletion = if scope.as_deref() == Some("org") {
        sqlx::query("DELETE FROM custom_providers WHERE org_id = $1 AND provider_id = $2")
            .bind("local")
            .bind(&id)
    } else {
        sqlx::query(
            "DELETE FROM user_custom_providers WHERE org_id = $1 AND provider_id = $2 AND user_id = $3",
        )
        .bind("local")
        .bind(&id)
        .bind("local")
    };
    let headers = request.headers();
    match deletion.execute(&storage.pool).await {
        Ok(result) if result.rows_affected() != 0 => {
            native_json(StatusCode::OK, json!({"ok": true}), headers)
        }
        Ok(_) => {
            let (status, body) = Refusal::NotFound.body();
            native_json(status, body, headers)
        }
        Err(error) => storage_error(&error, headers),
    }
}

fn storage_error(error: &sqlx::Error, headers: &axum::http::HeaderMap) -> Response {
    if error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::code)
        .as_deref()
        == Some("42P01")
    {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "error": "custom_providers_unavailable",
                "message": "Custom provider storage is unavailable — the app database is not configured or failed to start."
            }),
            headers,
        );
    }
    eprintln!("Native custom provider storage failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal server error"}),
        headers,
    )
}

#[derive(sqlx::FromRow)]
struct ProviderRow {
    provider_id: String,
    name: String,
    url: String,
    api_key: Option<String>,
    auth_scheme: Option<String>,
    headers: Option<String>,
    last_check: Option<Value>,
    models: Value,
    personal: bool,
    row_id: String,
    updated_at: DateTime<Utc>,
}

struct Decoded<'a> {
    api_key: Option<Cow<'a, str>>,
    headers: Option<Value>,
}

impl Decoded<'_> {
    fn saved<'a>(&'a self, row: &'a ProviderRow) -> Saved<'a> {
        Saved {
            url: &row.url,
            api_key: self.api_key.as_deref(),
            auth: row.auth_scheme.as_deref().and_then(AuthScheme::parse),
            headers: saved_headers(self.headers.as_ref()).collect(),
        }
    }
}
impl ProviderRow {
    fn decode(&self, key: &SecretKey) -> Result<Decoded<'_>, DecryptError> {
        Ok(Decoded {
            api_key: self.decoded_key(key)?,
            headers: self.decoded_headers(key)?,
        })
    }

    fn decoded_key(&self, key: &SecretKey) -> Result<Option<Cow<'_, str>>, DecryptError> {
        self.api_key
            .as_deref()
            .map(|stored| {
                Ok(match key.decrypt(stored)? {
                    Value::String(decoded) => Cow::Owned(decoded),
                    _ => Cow::Borrowed(stored),
                })
            })
            .transpose()
    }

    fn decoded_headers(&self, key: &SecretKey) -> Result<Option<Value>, DecryptError> {
        self.headers
            .as_deref()
            .map(|stored| key.decrypt(stored))
            .transpose()
    }

    fn settings(self, key: &SecretKey) -> Result<Value, DecryptError> {
        let has_api_key = self.decoded_key(key)?.is_some_and(|key| !key.is_empty());
        let decoded = self.decoded_headers(key)?;
        let headers: Vec<Value> = saved_headers(decoded.as_ref())
            .map(|header| {
                if header.secret {
                    json!({"name": header.name, "secret": true})
                } else {
                    json!({"name": header.name, "secret": false, "value": header.value})
                }
            })
            .collect();
        let auth_scheme = self
            .auth_scheme
            .as_deref()
            .and_then(AuthScheme::parse)
            .unwrap_or(AuthScheme::Bearer)
            .name();
        let models = match self.models {
            Value::Array(models) => models,
            _ => Vec::new(),
        };
        let mut settings = json!({
            "id": self.provider_id,
            "name": self.name,
            "url": self.url,
            "hasApiKey": has_api_key,
            "authScheme": auth_scheme,
            "headers": headers,
            "models": models,
            "scope": if self.personal { "user" } else { "org" },
        });
        if let Some(last_check) = self.last_check
            && let Some(at) = last_check.get("at").and_then(Value::as_str)
            && let Some(ok) = last_check.get("ok").and_then(Value::as_bool)
        {
            let mut check = json!({"at": at, "ok": ok});
            if let Some(message) = last_check.get("message").and_then(Value::as_str) {
                check["message"] = json!(message);
            }
            settings["lastCheck"] = check;
        }
        Ok(settings)
    }
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ProviderAuthorityLoadError {
    #[error("custom provider storage failed")]
    Storage,
    #[error("custom provider secret decryption failed")]
    Decrypt,
    #[error("custom provider request headers are invalid")]
    InvalidHeaders,
}

pub(super) struct StoredProviderAuthority {
    pub(super) provider_id: String,
    pub(super) url: String,
    pub(super) request_headers: HeaderMap,
}

pub(super) async fn load_provider_authority(
    pool: &PgPool,
    key: &SecretKey,
    org_id: &str,
    user_id: Option<&str>,
    provider_id: &str,
) -> Result<Option<StoredProviderAuthority>, ProviderAuthorityLoadError> {
    let row = match user_id {
        Some(user_id) => {
            persist::lookup_scoped(pool, true, org_id, user_id, provider_id).await
        }
        None => persist::lookup_scoped(pool, false, org_id, "", provider_id).await,
    }
    .map_err(|_| ProviderAuthorityLoadError::Storage)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let decoded = row
        .decode(key)
        .map_err(|_| ProviderAuthorityLoadError::Decrypt)?;
    let saved = decoded.saved(&row);
    let resolved = draft::Resolved {
        api_key: saved.api_key,
        auth: saved.auth,
        headers: saved.headers,
        keep_check: false,
    };
    let request_headers = check_client::request_headers(&resolved, true)
        .ok_or(ProviderAuthorityLoadError::InvalidHeaders)?;
    Ok(Some(StoredProviderAuthority {
        provider_id: row.provider_id.clone(),
        url: row.url.clone(),
        request_headers,
    }))
}

fn saved_headers(value: Option<&Value>) -> impl Iterator<Item = Header<'_>> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|header| {
            Some(Header {
                name: header.get("name")?.as_str()?,
                value: header.get("value")?.as_str()?,
                secret: header.get("secret").and_then(Value::as_bool) != Some(false),
            })
        })
}
