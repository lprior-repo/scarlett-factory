//! Native local Factory status surfaces and local voice-settings preferences.

#![forbid(unsafe_code)]

use axum::extract::Extension;
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_sandbox_env_input::{SecretKey, factory_secret_read::read_secret};
use super::{
    ProjectReads, factory_projects, factory_request_gate::local_request, native_json,
    native_raw_json,
};

const VERSIONS: &str = include_str!("factory-status-voice-versions.json");
#[path = "factory-status-voice-transcribe.rs"]
mod transcribe;

#[derive(Clone, Copy)]
pub(super) struct SttModel {
    pub(super) provider: &'static str,
    pub(super) model: &'static str,
    pub(super) label: &'static str,
}

pub(super) const MODELS: &[SttModel] = &[
    SttModel {
        provider: "openai",
        model: "whisper-1",
        label: "OpenAI Whisper",
    },
    SttModel {
        provider: "openai",
        model: "gpt-4o-transcribe",
        label: "OpenAI GPT-4o Transcribe",
    },
    SttModel {
        provider: "openai",
        model: "gpt-4o-mini-transcribe",
        label: "OpenAI GPT-4o mini Transcribe",
    },
    SttModel {
        provider: "groq",
        model: "whisper-large-v3-turbo",
        label: "Groq Whisper Large v3 Turbo",
    },
    SttModel {
        provider: "groq",
        model: "whisper-large-v3",
        label: "Groq Whisper Large v3",
    },
    SttModel {
        provider: "deepgram",
        model: "nova-3",
        label: "Deepgram Nova-3",
    },
    SttModel {
        provider: "mistral",
        model: "voxtral-mini-latest",
        label: "Mistral Voxtral Mini",
    },
    SttModel {
        provider: "alibaba",
        model: "qwen3-asr-flash",
        label: "Alibaba Qwen3 ASR Flash",
    },
    SttModel {
        provider: "alibaba-cn",
        model: "qwen3-asr-flash",
        label: "Alibaba Qwen3 ASR Flash (China)",
    },
    SttModel {
        provider: "scaleway",
        model: "whisper-large-v3",
        label: "Scaleway Whisper Large v3",
    },
    SttModel {
        provider: "nvidia",
        model: "openai/whisper-large-v3",
        label: "Nvidia Whisper Large v3",
    },
    SttModel {
        provider: "nearai",
        model: "openai/whisper-large-v3",
        label: "NEAR AI Whisper Large v3",
    },
    SttModel {
        provider: "evroc",
        model: "openai/whisper-large-v3-turbo",
        label: "evroc Whisper Large v3 Turbo",
    },
    SttModel {
        provider: "evroc",
        model: "openai/whisper-large-v3",
        label: "evroc Whisper Large v3",
    },
    SttModel {
        provider: "evroc",
        model: "KBLab/kb-whisper-large",
        label: "evroc KB-Whisper Large",
    },
];

pub(super) const PROVIDERS: &[(&str, &str)] = &[
    ("openai", "OPENAI_API_KEY"),
    ("groq", "GROQ_API_KEY"),
    ("deepgram", "DEEPGRAM_API_KEY"),
    ("mistral", "MISTRAL_API_KEY"),
    ("alibaba", "DASHSCOPE_API_KEY"),
    ("alibaba-cn", "DASHSCOPE_API_KEY"),
    ("scaleway", "SCALEWAY_API_KEY"),
    ("nvidia", "NVIDIA_API_KEY"),
    ("nearai", "NEARAI_API_KEY"),
    ("evroc", "EVROC_API_KEY"),
];

#[derive(sqlx::FromRow)]
pub(super) struct SavedVoice {
    pub(super) provider: String,
    pub(super) model: String,
}

#[derive(sqlx::FromRow)]
struct GithubInstallation {
    external_id: String,
    account_name: Option<String>,
    account_type: Option<String>,
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    request: axum::extract::Request,
) -> Response {
    let path = request.uri().path();
    let method = request.method().clone();
    // The gate answers non-local requests to Standard-auth routes with 401 before this handler
    // runs (factory-request-gate.rs `auth_mode`); github/status and config/versions pass through
    // to answer their own auth, so this handler checks locality itself where it matters.
    if method == Method::GET && path == "/web/config/versions" {
        return native_raw_json(StatusCode::OK, VERSIONS.trim_end(), request.headers());
    }
    if method == Method::GET && path == "/web/github/status" {
        // Missing config answers before any auth (`integrations/github/routes.js:224-233`); a configured
        // integration needs a tenant, which only a local request resolves (`local-auth.js:39-46`).
        if !storage.integrations.contains(&"github") {
            return native_json(StatusCode::OK, github_missing_config(), request.headers());
        }
        if !local_request(&request) {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized","reason":"auth_required"}),
                request.headers(),
            );
        }
        return github_configured_status(&storage.pool, request.headers()).await;
    }
    if method == Method::GET && path == "/web/status" {
        return native_json(StatusCode::OK, json!({"problems": []}), request.headers());
    }
    if path == "/web/voice/settings" && (method == Method::GET || method == Method::PUT) {
        return voice_settings(&storage, method, request).await;
    }
    if method == Method::POST && path == "/web/voice/transcribe" {
        return transcribe::transcribe(&storage, request).await;
    }
    if method == Method::POST && path == "/web/voice/live-session" {
        return transcribe::live_session(&storage, request).await;
    }
    // Only the registered method/path pairs above reach this handler (the gate rejects the rest).
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":"Not Found"}),
        request.headers(),
    )
}

fn github_missing_config() -> Value {
    let state_secret_configured = std::env::var("FACTORY_STATE_SECRET")
        .ok()
        .is_some_and(|value| !value.is_empty());
    json!({
        "enabled": false,
        "connected": false,
        "installations": [],
        "reason": "missing_config",
        "diagnostics": {
            "githubAppConfigured": false,
            "factoryAuthEnabled": true,
            "appDbConfigured": true,
            "stateSecretConfigured": state_secret_configured,
            "sandboxEnabled": true,
            "sandboxProvider": "local",
            "missingGithubAppEnvVars": [
                "GITHUB_APP_ID",
                "GITHUB_APP_PRIVATE_KEY",
                "GITHUB_APP_CLIENT_ID",
                "GITHUB_APP_CLIENT_SECRET",
                "GITHUB_APP_SLUG"
            ]
        }
    })
}

async fn github_configured_status(pool: &PgPool, headers: &axum::http::HeaderMap) -> Response {
    if ensure_installation_schema(pool).await.is_err() {
        return internal_error(headers);
    }
    let rows = sqlx::query_as::<_, GithubInstallation>(
        "SELECT external_id, account_name, account_type FROM source_control_installations WHERE integration_id = 'github' AND org_id = 'local'",
    )
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(_) => return internal_error(headers),
    };
    let connected = !rows.is_empty();
    let installations = rows
        .into_iter()
        .map(|row| {
            json!({
                "installationId": javascript_number(&row.external_id),
                "accountLogin": row.account_name,
                "accountType": row.account_type
            })
        })
        .collect::<Vec<_>>();
    let state_secret_configured = std::env::var("FACTORY_STATE_SECRET")
        .ok()
        .is_some_and(|value| !value.is_empty());
    native_json(
        StatusCode::OK,
        json!({
            "enabled":true,
            "sandboxEnabled":true,
            "connected":connected,
            "installations":installations,
            "reason":if connected {"ready"} else {"not_connected"},
            "diagnostics":{
                "githubAppConfigured":true,
                "factoryAuthEnabled":true,
                "appDbConfigured":true,
                "stateSecretConfigured":state_secret_configured,
                "sandboxEnabled":true,
                "sandboxProvider":"local",
                "missingGithubAppEnvVars":[]
            }
        }),
        headers,
    )
}

async fn ensure_installation_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("CREATE TABLE IF NOT EXISTS source_control_installations (id uuid PRIMARY KEY, integration_id text NOT NULL, org_id text NOT NULL, connected_by_user_id text NOT NULL, external_id text NOT NULL, account_name text NULL, account_type text NULL, provider_metadata jsonb NOT NULL, created_at timestamptz NOT NULL)")
        .execute(pool)
        .await?;
    sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS source_control_installations_integration_org_external_unique ON source_control_installations (integration_id, org_id, external_id)")
        .execute(pool)
        .await?;
    Ok(())
}

fn javascript_number(text: &str) -> Value {
    let number = if text.trim().is_empty() {
        Some(0.0)
    } else {
        text.parse::<f64>().ok()
    };
    number
        .and_then(serde_json::Number::from_f64)
        .map(Value::Number)
        .map_or(Value::Null, std::convert::identity)
}

pub(super) fn internal_error(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}

const LOCAL: &str = "local";

/// The credential rows and settings row a voice request uses. Without `factoryId`, or for a Factory
/// project whose `modelScope` is not `factory`, these are the local user's. A `factory` project uses
/// its organization's shared credentials and its own settings row (`voicePolicy`).
pub(super) struct Scope {
    pub(super) name: &'static str,
    pub(super) user_keys: bool,
    pub(super) org_id: String,
    pub(super) user_id: String,
}

impl Scope {
    fn user() -> Self {
        Self {
            name: "user",
            user_keys: true,
            org_id: LOCAL.to_owned(),
            user_id: LOCAL.to_owned(),
        }
    }

    /// The shared (`user_id IS NULL`) credential rows of the local org.
    fn shared() -> Self {
        Self {
            name: "factory",
            user_keys: false,
            org_id: LOCAL.to_owned(),
            user_id: LOCAL.to_owned(),
        }
    }
}

#[derive(sqlx::FromRow)]
struct CredentialRow {
    provider: String,
    user_id: Option<String>,
    data: sqlx::types::Json<Value>,
}

/// A stored `api_key` credential: its provider and its key when the stored key is a string.
struct ApiKey {
    provider: String,
    key: Option<String>,
}

/// The credential rows the scope may use: the user's rows, or the shared rows of a Factory project.
/// A stored secret that cannot be decrypted fails the request.
async fn api_keys(
    pool: &PgPool,
    key: &SecretKey,
    scope: &Scope,
    headers: &axum::http::HeaderMap,
) -> Result<Vec<ApiKey>, Response> {
    let rows = sqlx::query_as::<_, CredentialRow>(
        "SELECT provider, user_id, data FROM model_provider_credentials WHERE org_id = $1 AND (user_id IS NULL OR user_id = $2)",
    )
    .bind(scope.org_id.as_str())
    .bind(scope.user_id.as_str())
    .fetch_all(pool)
    .await
    .map_err(|_| unavailable(headers))?;
    rows.into_iter()
        .filter(|row| row.user_id.is_some() == scope.user_keys)
        .map(|row| -> Result<Option<ApiKey>, Response> {
            let secret = read_secret(key, row.data.0)
                .map_err(|_| internal_error(headers))?
                .value;
            Ok(
                (secret.get("type").and_then(Value::as_str) == Some("api_key")).then(|| ApiKey {
                    provider: row.provider,
                    key: secret.get("key").and_then(Value::as_str).map(str::to_owned),
                }),
            )
        })
        .filter_map(Result::transpose)
        .collect()
}

/// `saved` for a provider: its voice key is stored under `openai-codex` for `openai`, and a key only
/// counts when it is a non-empty string.
fn has_key(keys: &[ApiKey], provider: &str) -> bool {
    let id = if provider == "openai" {
        "openai-codex"
    } else {
        provider
    };
    keys.iter()
        .any(|key| key.provider == id && key.key.as_deref().is_some_and(|value| !value.is_empty()))
}

pub(super) fn query_factory_id(uri: &axum::http::Uri) -> Option<String> {
    uri.query()
        .and_then(|query| {
            form_urlencoded::parse(query.as_bytes())
                .find_map(|(key, value)| (key == "factoryId").then(|| value.into_owned()))
        })
        .filter(|id| !id.is_empty())
}

/// A non-empty `factoryId` resolves the Factory project for the local tenant; a missing project,
/// including another organization's, is a 404 before any voice storage is touched.
pub(super) async fn factory_scope(
    storage: &ProjectReads,
    headers: &axum::http::HeaderMap,
    id: &str,
) -> Result<Scope, Response> {
    let project = factory_projects::get(&storage.pool, LOCAL, id)
        .await
        .map_err(|_| internal_error(headers))?;
    let Some(project) = project else {
        return Err(native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"factory_project_not_found"}),
            headers,
        ));
    };
    let record = &project["project"];
    if record["modelScope"].as_str() != Some("factory") {
        return Ok(Scope::user());
    }
    match (record["orgId"].as_str(), record["id"].as_str()) {
        (Some(org_id), Some(project_id)) => Ok(Scope {
            name: "factory",
            user_keys: false,
            org_id: org_id.to_owned(),
            user_id: format!("factory-project:{project_id}"),
        }),
        _ => Err(internal_error(headers)),
    }
}

fn settings_response(
    headers: &axum::http::HeaderMap,
    scope: &Scope,
    keys: &[ApiKey],
    saved: Option<SavedVoice>,
) -> Response {
    let choice = saved.filter(|entry| valid_model(&entry.provider, &entry.model));
    let selected = choice
        .as_ref()
        .map(|entry| json!({"provider":entry.provider,"model":entry.model}));
    let effective = match &choice {
        Some(entry) if has_key(keys, &entry.provider) => {
            Some(json!({"provider":entry.provider,"model":entry.model}))
        }
        Some(_) => None,
        None => MODELS
            .iter()
            .find(|entry| has_key(keys, entry.provider))
            .map(|entry| json!({"provider":entry.provider,"model":entry.model})),
    };
    let key_rows = PROVIDERS
        .iter()
        .map(|(provider, env_var)| {
            json!({"provider":provider,"envVar":env_var,"saved":has_key(keys, provider),"fromEnv":false})
        })
        .collect::<Vec<_>>();
    native_json(
        StatusCode::OK,
        json!({
            "scope":scope.name,
            "selected":selected,
            "canEdit":true,
            "effective":effective,
            "models":MODELS.iter().map(|entry| json!({"provider":entry.provider,"model":entry.model,"label":entry.label})).collect::<Vec<_>>(),
            "keys":key_rows
        }),
        headers,
    )
}

async fn voice_settings(
    storage: &ProjectReads,
    method: Method,
    request: axum::extract::Request,
) -> Response {
    let headers = request.headers().clone();
    let (factory_id, body) = if method == Method::GET {
        (query_factory_id(request.uri()), None)
    } else {
        let bytes = match axum::body::to_bytes(request.into_body(), usize::MAX).await {
            Ok(bytes) => bytes,
            Err(_) => return bad_voice_body(&headers),
        };
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => {
                let factory_id = value
                    .get("factoryId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned);
                (factory_id, Some(value))
            }
            Err(_) => return bad_voice_body(&headers),
        }
    };
    let scope = match factory_id {
        None => Scope::user(),
        Some(id) => match factory_scope(storage, &headers, &id).await {
            Ok(scope) => scope,
            Err(response) => return response,
        },
    };
    let update = match body.map(validate_body).transpose() {
        Ok(update) => update,
        Err(message) => {
            return native_json(StatusCode::BAD_REQUEST, json!({"error":message}), &headers);
        }
    };
    let pool = &storage.pool;
    if ensure_schema(pool).await.is_err() {
        return unavailable(&headers);
    }
    if let Some(change) = update {
        let written = match change {
            Some((provider, model)) => {
                sqlx::query("INSERT INTO voice_settings (id, org_id, user_id, provider, model, updated_at) VALUES (gen_random_uuid(), $1, $2, $3, $4, NOW()) ON CONFLICT (org_id, user_id) DO UPDATE SET provider = EXCLUDED.provider, model = EXCLUDED.model, updated_at = NOW()")
                    .bind(scope.org_id.as_str())
                    .bind(scope.user_id.as_str())
                    .bind(provider)
                    .bind(model)
                    .execute(pool)
                    .await
            }
            None => {
                sqlx::query("DELETE FROM voice_settings WHERE org_id = $1 AND user_id = $2")
                    .bind(scope.org_id.as_str())
                    .bind(scope.user_id.as_str())
                    .execute(pool)
                    .await
            }
        };
        if written.is_err() {
            return unavailable(&headers);
        }
    }
    let saved = match sqlx::query_as::<_, SavedVoice>(
        "SELECT provider, model FROM voice_settings WHERE org_id = $1 AND user_id = $2",
    )
    .bind(scope.org_id.as_str())
    .bind(scope.user_id.as_str())
    .fetch_optional(pool)
    .await
    {
        Ok(saved) => saved,
        Err(_) => return unavailable(&headers),
    };
    let keys = match api_keys(pool, &storage.sandbox_env_key, &scope, &headers).await {
        Ok(keys) => keys,
        Err(response) => return response,
    };
    settings_response(&headers, &scope, &keys, saved)
}

fn bad_voice_body(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Expected { provider, model }."}),
        headers,
    )
}

pub(super) fn unavailable(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "error":"voice_settings_unavailable",
            "message":"Voice settings storage is unavailable — the app database is not configured or failed to start."
        }),
        headers,
    )
}

fn validate_body(value: Value) -> Result<Option<(String, String)>, String> {
    let Some(object) = value.as_object() else {
        return Err("Expected { provider, model }.".to_owned());
    };
    if let Some(factory_id) = object.get("factoryId")
        && (!factory_id.is_string() || factory_id.as_str().is_some_and(str::is_empty))
    {
        return Err("Expected { provider, model }.".to_owned());
    }
    match object.get("provider") {
        Some(Value::Null) => Ok(None),
        Some(Value::String(provider)) if !provider.is_empty() => {
            let Some(Value::String(model)) = object.get("model") else {
                return Err("Expected { provider, model }.".to_owned());
            };
            if model.is_empty() {
                return Err("Expected { provider, model }.".to_owned());
            }
            if valid_model(provider, model) {
                Ok(Some((provider.clone(), model.clone())))
            } else {
                Err("Expected { provider, model }.".to_owned())
            }
        }
        _ => Err("Expected { provider, model }.".to_owned()),
    }
}

pub(super) async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("CREATE TABLE IF NOT EXISTS voice_settings (id uuid PRIMARY KEY, org_id text NOT NULL, user_id text NOT NULL, provider text NOT NULL, model text NOT NULL, updated_at timestamptz NOT NULL)")
        .execute(pool)
        .await?;
    sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS voice_settings_org_user_key ON voice_settings (org_id, user_id)")
        .execute(pool)
        .await?;
    Ok(())
}

pub(super) fn valid_model(provider: &str, model: &str) -> bool {
    MODELS
        .iter()
        .any(|entry| entry.provider == provider && entry.model == model)
}
