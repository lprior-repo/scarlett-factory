//! Native local Factory status surfaces and local voice-settings preferences.

#![forbid(unsafe_code)]

use axum::extract::{Extension, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::path::PathBuf;

use super::{
    Original, ProjectReads, factory_request_gate::local_request, native_json, native_raw_json,
    original,
};

const VERSIONS: &str = include_str!("factory-status-voice-versions.json");

#[derive(Clone, Copy)]
struct SttModel {
    provider: &'static str,
    model: &'static str,
    label: &'static str,
}

const MODELS: &[SttModel] = &[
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

const PROVIDERS: &[(&str, &str)] = &[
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
struct SavedVoice {
    provider: String,
    model: String,
}

#[derive(sqlx::FromRow)]
struct GithubInstallation {
    external_id: String,
    account_name: Option<String>,
    account_type: Option<String>,
}

pub(super) async fn handle(
    State(original_state): State<Original>,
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
        return voice_settings(&storage.pool, method, original_state, request).await;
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

fn internal_error(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}
async fn voice_settings(
    pool: &PgPool,
    method: Method,
    original_state: Original,
    request: axum::extract::Request,
) -> Response {
    let headers = request.headers().clone();
    let factory_id = if method == Method::GET {
        request.uri().query().and_then(|query| {
            form_urlencoded::parse(query.as_bytes())
                .find_map(|(key, value)| (key == "factoryId").then(|| value.into_owned()))
        })
    } else {
        None
    };
    if factory_id.as_deref().is_some_and(|id| !id.is_empty()) {
        return original::proxy(State(original_state), request).await;
    }
    let saved_body = if method == Method::PUT {
        let (parts, body) = request.into_parts();
        let bytes = match axum::body::to_bytes(body, usize::MAX).await {
            Ok(body) => body,
            Err(_) => return bad_voice_body(&headers),
        };
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => {
                if value
                    .get("factoryId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.is_empty())
                {
                    let request =
                        axum::extract::Request::from_parts(parts, axum::body::Body::from(bytes));
                    return original::proxy(State(original_state), request).await;
                }
                match validate_body(value) {
                    Ok(body) => Some(body),
                    Err(message) => {
                        return native_json(
                            StatusCode::BAD_REQUEST,
                            json!({"error":message}),
                            &headers,
                        );
                    }
                }
            }
            Err(_) => return bad_voice_body(&headers),
        }
    } else {
        None
    };
    if ensure_schema(pool).await.is_err() {
        return unavailable(&headers);
    }
    if let Some(body) = saved_body {
        if let Some((provider, model)) = body {
            let result = sqlx::query("INSERT INTO voice_settings (id, org_id, user_id, provider, model, updated_at) VALUES (gen_random_uuid(), 'local', 'local', $1, $2, NOW()) ON CONFLICT (org_id, user_id) DO UPDATE SET provider = EXCLUDED.provider, model = EXCLUDED.model, updated_at = NOW()")
                .bind(provider)
                .bind(model)
                .execute(pool)
                .await;
            if result.is_err() {
                return unavailable(&headers);
            }
        } else if sqlx::query(
            "DELETE FROM voice_settings WHERE org_id = 'local' AND user_id = 'local'",
        )
        .execute(pool)
        .await
        .is_err()
        {
            return unavailable(&headers);
        }
    }
    let saved = sqlx::query_as::<_, SavedVoice>(
        "SELECT provider, model FROM voice_settings WHERE org_id = 'local' AND user_id = 'local'",
    )
    .fetch_optional(pool)
    .await;
    let saved = match saved {
        Ok(record) => record,
        Err(_) => return unavailable(&headers),
    };
    let stored = stored_api_keys().await;
    let model_choice = saved
        .as_ref()
        .filter(|entry| valid_model(&entry.provider, &entry.model));
    let selected = model_choice.map(|entry| json!({"provider":entry.provider,"model":entry.model}));
    let effective = match model_choice {
        Some(entry) if provider_key(&entry.provider, &stored).is_some() => {
            Some(json!({"provider":entry.provider,"model":entry.model}))
        }
        Some(_) => None,
        None => {
            first_model(&stored).map(|entry| json!({"provider":entry.provider,"model":entry.model}))
        }
    };
    let keys = PROVIDERS
        .iter()
        .map(|(provider, env_var)| {
            json!({"provider":provider,"envVar":env_var,"saved":provider_key(provider, &stored).is_some(),"fromEnv":key_from_env(provider, env_var, &stored)})
        })
        .collect::<Vec<_>>();
    native_json(
        StatusCode::OK,
        json!({
            "scope":"user",
            "selected":selected,
            "canEdit":true,
            "effective":effective,
            "models":MODELS.iter().map(|entry| json!({"provider":entry.provider,"model":entry.model,"label":entry.label})).collect::<Vec<_>>(),
            "keys":keys
        }),
        &headers,
    )
}

fn bad_voice_body(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Expected { provider, model }."}),
        headers,
    )
}

fn unavailable(headers: &axum::http::HeaderMap) -> Response {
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

async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("CREATE TABLE IF NOT EXISTS voice_settings (id uuid PRIMARY KEY, org_id text NOT NULL, user_id text NOT NULL, provider text NOT NULL, model text NOT NULL, updated_at timestamptz NOT NULL)")
        .execute(pool)
        .await?;
    sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS voice_settings_org_user_key ON voice_settings (org_id, user_id)")
        .execute(pool)
        .await?;
    Ok(())
}

fn valid_model(provider: &str, model: &str) -> bool {
    MODELS
        .iter()
        .any(|entry| entry.provider == provider && entry.model == model)
}

fn env_key(env_var: &str) -> Option<String> {
    std::env::var(env_var)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Stored `apikey:<provider>` credentials; a missing or unparsable auth file holds none (`code-sdk/auth/storage.js:124-135`).
async fn stored_api_keys() -> Value {
    let Some(path) = auth_file() else {
        return Value::Null;
    };
    tokio::fs::read(path)
        .await
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null)
}

/// `$MASTRA_APP_DATA_DIR`, else `$XDG_DATA_HOME/mastracode`, else `~/.local/share/mastracode` (`utils/project.js:132-141`).
fn auth_file() -> Option<PathBuf> {
    let dir = env_path("MASTRA_APP_DATA_DIR")
        .or_else(|| env_path("XDG_DATA_HOME").map(|path| path.join("mastracode")))
        .or_else(|| env_path("HOME").map(|path| path.join(".local/share/mastracode")))?;
    Some(dir.join("auth.json"))
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn stored_key(stored: &Value, provider: &str) -> Option<String> {
    let credential = stored.get(format!("apikey:{provider}").as_str())?;
    if credential.get("type")?.as_str()? != "api_key" {
        return None;
    }
    credential
        .get("key")?
        .as_str()
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
}

/// Env wins over the stored key (`voice/transcribe.js:10-13`); either one makes the provider `saved`.
fn provider_key(provider: &str, stored: &Value) -> Option<String> {
    let (_, env_var) = PROVIDERS
        .iter()
        .find(|(candidate, _)| *candidate == provider)?;
    env_key(env_var).or_else(|| stored_key(stored, provider))
}

/// Mirrors `routes/voice.js:62`: an env key is `fromEnv` unless it equals the stored key.
fn key_from_env(provider: &str, env_var: &str, stored: &Value) -> bool {
    env_key(env_var).is_some_and(|env| {
        stored_key(stored, provider).as_deref().map(str::trim) != Some(env.as_str())
    })
}

fn first_model(stored: &Value) -> Option<&'static SttModel> {
    MODELS
        .iter()
        .find(|entry| provider_key(entry.provider, stored).is_some())
}
