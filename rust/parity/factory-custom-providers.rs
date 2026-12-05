//! Scoped settings and connection checks for Scarlett's local Factory.

use std::borrow::Cow;

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

use super::factory_sandbox_env_input::{DecryptError, EncryptError, SecretKey};
use super::{
    Original, ProjectReads, local_mutation_request, native_json, original, plain_loopback_request,
};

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

fn mutation_key<'a>(
    original: &Original,
    storage: &'a ProjectReads,
    request: &Request,
) -> Option<&'a SecretKey> {
    storage.sandbox_env_key.as_ref().filter(|_| {
        // Do not modify rows behind an original controller's in-memory cache.
        matches!(original, Original::Disabled)
            && storage.native_features
            && storage.local_factory_settings
            && local_mutation_request(request)
    })
}

pub(super) async fn save(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let Some(key) =
        mutation_key(&original, &storage, &request).filter(|_| storage.cold_model_catalog)
    else {
        return original::proxy(State(original), request).await;
    };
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
        let Some(client) = storage.provider_check_client.as_ref() else {
            return original::proxy(
                State(original),
                Request::from_parts(parts, Body::from(bytes)),
            )
            .await;
        };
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

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let Some(key) = storage.sandbox_env_key.as_ref().filter(|_| {
        storage.local_factory_settings
            && request.method() == Method::GET
            && plain_loopback_request(&request)
    }) else {
        return original::proxy(State(original), request).await;
    };
    let (parts, _) = request.into_parts();
    let headers = parts.headers;
    let reply = |status, body| native_json(status, body, &headers);
    // LocalFactoryAuth selects the local organization and member; request inputs
    // cannot supply an owner. Keep member rows first, each scope sorted by name.
    let rows = sqlx::query_as::<_, ProviderRow>(
        "SELECT provider_id, name, url, api_key, auth_scheme, headers, last_check, models, id::text AS row_id, updated_at, true AS personal \
         FROM user_custom_providers WHERE org_id = $1 AND user_id = $2 \
         UNION ALL \
         SELECT provider_id, name, url, api_key, auth_scheme, headers, last_check, models, id::text AS row_id, updated_at, false AS personal \
         FROM custom_providers WHERE org_id = $1 \
         ORDER BY personal DESC, name ASC",
    )
    .bind("local")
    .bind("local")
    .fetch_all(&storage.pool)
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) => return storage_error(&error, &headers),
    };
    match rows
        .into_iter()
        .map(|row| row.settings(key))
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(providers) => reply(StatusCode::OK, json!({"providers": providers})),
        Err(error) => reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": error.to_string()}),
        ),
    }
}

pub(super) async fn remove(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(id)) = path else {
        return original::proxy(State(original), request).await;
    };
    if mutation_key(&original, &storage, &request).is_none() {
        return original::proxy(State(original), request).await;
    }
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
