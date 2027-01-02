use std::{borrow::Cow, sync::Arc};

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use rig_reqwest::reqwest::header::HeaderMap;
use scarlett_runtime::outbound_http::{self, AddressError, AddressPolicy, PinnedEndpoint};
use serde_json::{Value, json};

use super::catalog_custom_reads::url_problem;
use super::catalog_routes::{CustomProviders, custom_providers_unavailable};
use super::sandbox_env_input::{DecryptError, EncryptError, SecretKey};
use super::{ProjectReads, native_json};

#[path = "custom-provider-check-client.rs"]
mod check_client;
#[path = "custom-provider-check-route.rs"]
mod check_route;
#[path = "custom-provider-diagnostics.rs"]
mod diagnostics;
#[path = "custom-provider-draft.rs"]
mod draft;
#[path = "custom-provider-save.rs"]
mod persist;

pub(super) use check_route::check;

use draft::{AuthScheme, Header, Refusal, Resolved, Saved};

const BODY_LIMIT: usize = 4_718_592;

const BUILT_IN_PROVIDERS: &str = include_str!("../../../assets/models-dev-provider-ids.txt");

pub(super) fn reserved_id(id: &str) -> bool {
    matches!(
        id,
        "amazon-bedrock"
            | "constructor"
            | "github-copilot"
            | "google-vertex"
            | "kimi-for-coding"
            | "scarlett"
            | "scarlett-gateway"
            | "scarlettcode"
            | "openai-codex"
    ) || BUILT_IN_PROVIDERS.lines().any(|built_in| built_in == id)
}

pub(super) fn hosted_on_platform() -> bool {
    crate::launch_environment::var("SCARLETT_DEPLOYMENT_ID").is_some_and(|id| !id.trim().is_empty())
}

pub(super) struct TurnProvider {
    pub(super) url: String,
    pub(super) headers: HeaderMap,
    pub(super) pinned: PinnedEndpoint,
    pub(super) redactor: TurnErrorRedactor,
}

async fn pin_endpoint(url: &url::Url, hosted: bool) -> Result<PinnedEndpoint, AddressError> {
    let policy = if hosted { AddressPolicy::Public } else { AddressPolicy::Local };
    outbound_http::resolve(url, policy).await
}

pub(super) enum TurnProviderError {
    HostedUnsupported,
    UnavailableScope,
    Storage(sqlx::Error),
    Invalid,
}

pub(super) fn turn_selection_problem(url: &str, hosted: bool) -> bool {
    hosted || draft::ConnectionDraft::stored(url).is_err()
        || !url::Url::parse(url).is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"))
}

fn ensure_custom_turn_supported(hosted: bool) -> Result<(), TurnProviderError> {
    if hosted {
        Err(TurnProviderError::HostedUnsupported)
    } else {
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct TurnErrorRedactor(std::sync::Arc<diagnostics::Secrets>);

#[cfg(test)]
#[path = "custom-provider-lifecycle-tests.rs"]
mod lifecycle_tests;
#[cfg(test)]
#[path = "custom-provider-turn-tests.rs"]
mod turn_tests;

impl TurnErrorRedactor {
    pub(super) fn from_api_key(api_key: &str) -> Self {
        Self(std::sync::Arc::new(diagnostics::Secrets::new(
            Some(api_key),
            &[],
        )))
    }

    pub(super) fn message(&self, raw: &str) -> String {
        self.0.safe_message(raw)
    }

    pub(super) fn event(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.message(text),
            Value::Array(values) => values.iter_mut().for_each(|value| self.event(value)),
            Value::Object(values) => values.values_mut().for_each(|value| self.event(value)),
            _ => {}
        }
    }

    pub(super) fn streaming(&self) -> diagnostics::StreamingSecrets {
        diagnostics::StreamingSecrets::new(std::sync::Arc::clone(&self.0))
    }
}

impl scarlett_runtime::providers::StreamingTextRedactor for diagnostics::StreamingSecrets {
    fn push(&mut self, text: &str, flush: bool) -> Result<String, String> {
        diagnostics::StreamingSecrets::push(self, text, flush)
    }

    fn cancel(&mut self) {
        diagnostics::StreamingSecrets::cancel(self);
    }
}

pub(super) async fn preference_model_allowed(
    storage: &ProjectReads,
    provider_id: &str,
    model: &str,
    owner: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let models: Option<Value> = if let Some(owner) = owner {
        sqlx::query_scalar(
            "SELECT models FROM user_custom_providers \
             WHERE org_id = 'local' AND user_id = $1 AND provider_id = $2",
        )
        .bind(owner)
        .bind(provider_id)
        .fetch_optional(&storage.pool)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT models FROM custom_providers \
             WHERE org_id = 'local' AND provider_id = $1",
        )
        .bind(provider_id)
        .fetch_optional(&storage.pool)
        .await?
    };
    // A provider with no discovered models yet is allowed; a missing provider is not.
    Ok(models.is_some_and(|value| {
        value.as_array().is_some_and(|models| {
            models.is_empty() || models.iter().any(|entry| entry.as_str() == Some(model))
        })
    }))
}

pub(super) async fn turn_provider(
    storage: &ProjectReads,
    provider_id: &str,
    owner: Option<&str>,
) -> Result<TurnProvider, TurnProviderError> {
    turn_provider_for(storage, "local", provider_id, owner).await
}

pub(super) async fn turn_provider_for(
    storage: &ProjectReads,
    org: &str,
    provider_id: &str,
    owner: Option<&str>,
) -> Result<TurnProvider, TurnProviderError> {
    let hosted = hosted_on_platform();
    ensure_custom_turn_supported(hosted)?;
    let personal = owner.is_some();
    let row = persist::lookup_owner_for(
        &storage.pool,
        org,
        personal,
        owner.unwrap_or_default(),
        provider_id,
    )
    .await
    .map_err(|error| match error {
        persist::SaveError::Storage(error) => TurnProviderError::Storage(error),
        _ => TurnProviderError::Invalid,
    })?
    .ok_or(TurnProviderError::UnavailableScope)?;
    let connection =
        draft::ConnectionDraft::stored(&row.url).map_err(|_| TurnProviderError::Invalid)?;
    let endpoint = check_client::validate_url(&row.url).map_err(|_| TurnProviderError::Invalid)?;
    let pinned = pin_endpoint(&endpoint, hosted).await.map_err(|_| TurnProviderError::Invalid)?;
    let decoded = row
        .decode(&storage.sandbox_env_key)
        .map_err(|_| TurnProviderError::Invalid)?;
    let saved = decoded.saved(&row);
    let resolved = connection
        .resolve(Some(&saved))
        .map_err(|_| TurnProviderError::Invalid)?;
    let headers =
        check_client::request_headers(&resolved, true).ok_or(TurnProviderError::Invalid)?;
    Ok(TurnProvider {
        url: row.url.clone(),
        headers,
        pinned,
        redactor: TurnErrorRedactor(std::sync::Arc::new(diagnostics::Secrets::new(
            resolved.api_key,
            &resolved.headers,
        ))),
    })
}

pub(super) fn unauthorized(request: &Request) -> Response {
    native_json(
        StatusCode::UNAUTHORIZED,
        json!({"error": "unauthorized"}),
        request.headers(),
    )
}

pub(super) async fn save(
    Extension(storage): Extension<ProjectReads>,
    Extension(domain): Extension<Arc<CustomProviders>>,
    request: Request,
) -> Response {
    if !super::request_gate::local_request(&request) {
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
    if !domain.initialize_model_catalog().await {
        return custom_providers_unavailable(&parts.headers);
    }
    let verified = if draft.check {
        match check_route::verify_save(&storage.pool, key, &draft).await {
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
    Extension(domain): Extension<Arc<CustomProviders>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if !super::request_gate::local_request(&request) {
        return unauthorized(&request);
    }
    if !domain.initialize_model_catalog().await {
        return custom_providers_unavailable(request.headers());
    }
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
    tracing::error!("Native custom provider storage failed: {error}");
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
            settings: Resolved {
                api_key: self.api_key.as_deref(),
                auth: row.auth_scheme.as_deref().and_then(AuthScheme::parse),
                headers: saved_headers(self.headers.as_ref()).collect(),
                keep_check: false,
            },
        }
    }
}
impl ProviderRow {
    fn decode(&self, key: &SecretKey) -> Result<Decoded<'_>, DecryptError> {
        let api_key = self
            .api_key
            .as_deref()
            .map(|stored| {
                Ok(match key.decrypt(stored)? {
                    Value::String(decoded) => Cow::Owned(decoded),
                    _ => Cow::Borrowed(stored),
                })
            })
            .transpose()?;
        let headers = self
            .headers
            .as_deref()
            .map(|stored| key.decrypt(stored))
            .transpose()?;
        Ok(Decoded { api_key, headers })
    }

    fn settings(self, key: &SecretKey) -> Result<Value, DecryptError> {
        let Decoded { api_key, headers } = self.decode(key)?;
        let has_api_key = api_key.is_some_and(|key| !key.is_empty());
        let headers: Vec<Value> = saved_headers(headers.as_ref())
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
