#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::extract::State as AxumState;
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use axum::routing::any;
use axum::{Extension, Router};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_sandbox_env_input::{SecretKey, factory_secret_read::read_secret};
use super::factory_request_auth::{RequestAuth, resolve_request_auth};
use super::{ProjectReads, factory_projects, native_json};

#[path = "factory-web-voice-agent.rs"]
pub(super) mod agent;
#[path = "factory-web-voice-provider.rs"]
mod provider;
#[path = "factory-web-voice-quota.rs"]
mod quota;

pub(super) use quota::{PersistentReserveError, reserve_persistent_rate_limit};

pub(super) const MAX_TRANSCRIBE_AUDIO_BYTES: usize = 8_388_608;
const MAX_SETTINGS_BODY_BYTES: usize = 65_536;
pub(super) const VOICE_REQUESTS_PER_MINUTE: usize = 20;
const RATE_WINDOW: Duration = Duration::from_secs(60);
const LOCAL: &str = "local";
const NO_KEY_PREFIX: &str = "Voice input needs a ";
const NO_KEY_SUFFIX: &str =
    " API key. Add one or pick another model in Settings → Models → Voice input.";
const ANY_KEY_HINT: &str = "Voice input needs a speech-to-text API key (for example OpenAI or Mistral). Add one in Settings → Models → Voice input.";
const BAD_BODY: &str = "Expected { provider, model }.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SttModel {
    provider: &'static str,
    model: &'static str,
    label: &'static str,
    resolver: provider::Resolver,
    realtime_model: Option<&'static str>,
}

use provider::Resolver::{Deepgram, Mistral, OpenAi, OpenAiCompatible};

const MODELS: &[SttModel] = &[
    SttModel {
        provider: "openai",
        model: "whisper-1",
        label: "OpenAI Whisper",
        resolver: OpenAi,
        realtime_model: None,
    },
    SttModel {
        provider: "openai",
        model: "gpt-4o-transcribe",
        label: "OpenAI GPT-4o Transcribe",
        resolver: OpenAi,
        realtime_model: None,
    },
    SttModel {
        provider: "openai",
        model: "gpt-4o-mini-transcribe",
        label: "OpenAI GPT-4o mini Transcribe",
        resolver: OpenAi,
        realtime_model: None,
    },
    SttModel {
        provider: "groq",
        model: "whisper-large-v3-turbo",
        label: "Groq Whisper Large v3 Turbo",
        resolver: OpenAiCompatible("https://api.groq.com/openai/v1"),
        realtime_model: None,
    },
    SttModel {
        provider: "groq",
        model: "whisper-large-v3",
        label: "Groq Whisper Large v3",
        resolver: OpenAiCompatible("https://api.groq.com/openai/v1"),
        realtime_model: None,
    },
    SttModel {
        provider: "deepgram",
        model: "nova-3",
        label: "Deepgram Nova-3",
        resolver: Deepgram,
        realtime_model: None,
    },
    SttModel {
        provider: "mistral",
        model: "voxtral-mini-latest",
        label: "Mistral Voxtral Mini",
        resolver: Mistral,
        realtime_model: Some("voxtral-mini-transcribe-realtime-3"),
    },
    SttModel {
        provider: "alibaba",
        model: "qwen3-asr-flash",
        label: "Alibaba Qwen3 ASR Flash",
        resolver: OpenAiCompatible("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
        realtime_model: None,
    },
    SttModel {
        provider: "alibaba-cn",
        model: "qwen3-asr-flash",
        label: "Alibaba Qwen3 ASR Flash (China)",
        resolver: OpenAiCompatible("https://dashscope.aliyuncs.com/compatible-mode/v1"),
        realtime_model: None,
    },
    SttModel {
        provider: "scaleway",
        model: "whisper-large-v3",
        label: "Scaleway Whisper Large v3",
        resolver: OpenAiCompatible("https://api.scaleway.ai/v1"),
        realtime_model: None,
    },
    SttModel {
        provider: "nvidia",
        model: "openai/whisper-large-v3",
        label: "Nvidia Whisper Large v3",
        resolver: OpenAiCompatible("https://integrate.api.nvidia.com/v1"),
        realtime_model: None,
    },
    SttModel {
        provider: "nearai",
        model: "openai/whisper-large-v3",
        label: "NEAR AI Whisper Large v3",
        resolver: OpenAiCompatible("https://cloud-api.near.ai/v1"),
        realtime_model: None,
    },
    SttModel {
        provider: "evroc",
        model: "openai/whisper-large-v3-turbo",
        label: "evroc Whisper Large v3 Turbo",
        resolver: OpenAiCompatible("https://models.think.evroc.com/v1"),
        realtime_model: None,
    },
    SttModel {
        provider: "evroc",
        model: "openai/whisper-large-v3",
        label: "evroc Whisper Large v3",
        resolver: OpenAiCompatible("https://models.think.evroc.com/v1"),
        realtime_model: None,
    },
    SttModel {
        provider: "evroc",
        model: "KBLab/kb-whisper-large",
        label: "evroc KB-Whisper Large",
        resolver: OpenAiCompatible("https://models.think.evroc.com/v1"),
        realtime_model: None,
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

const AUDIO_FILETYPES: &[(&str, &str)] = &[
    ("audio/webm", "webm"),
    ("video/webm", "webm"),
    ("audio/mp4", "m4a"),
    ("audio/x-m4a", "m4a"),
    ("audio/m4a", "m4a"),
    ("video/mp4", "mp4"),
    ("audio/mpeg", "mp3"),
    ("audio/mp3", "mp3"),
    ("audio/wav", "wav"),
    ("audio/x-wav", "wav"),
    ("audio/wave", "wav"),
    ("audio/ogg", "ogg"),
];

fn audio_filetype(mime_type: &str) -> &str {
    AUDIO_FILETYPES
        .iter()
        .find(|(known, _)| {
            known.eq_ignore_ascii_case(mime_type.split(';').next().unwrap_or_default().trim())
        })
        .map_or("webm", |(_, filetype)| filetype)
}

fn find_model(provider: &str, model: &str) -> Option<&'static SttModel> {
    MODELS
        .iter()
        .find(|entry| entry.provider == provider && entry.model == model)
}

fn default_model(provider: &str) -> Option<&'static SttModel> {
    MODELS.iter().find(|entry| entry.provider == provider)
}

async fn method_not_found(request: Request) -> Response {
    super::factory_request_gate::not_found(&request)
}

pub(super) fn routes() -> Router<super::Original> {
    Router::new()
        .route(
            "/web/voice/transcribe",
            any(method_not_found).post(transcribe),
        )
        .route(
            "/web/voice/live-session",
            any(method_not_found).post(live_session),
        )
}

#[derive(Clone)]
pub(super) struct Scope {
    pub(super) name: &'static str,
    pub(super) user_keys: bool,
    pub(super) org_id: String,
    pub(super) user_id: String,
}

impl Scope {
    pub(super) fn user(auth: &RequestAuth) -> Self {
        Self {
            name: "user",
            user_keys: true,
            org_id: auth.org_id.clone(),
            user_id: auth.user_id.clone(),
        }
    }

    pub(super) fn for_project(record: &Value, auth: &RequestAuth) -> Option<Self> {
        if record["modelScope"].as_str() != Some("factory")
            || record["orgId"].as_str() != Some(auth.org_id.as_str())
        {
            return None;
        }
        Some(Self {
            name: "factory",
            user_keys: false,
            org_id: record["orgId"].as_str()?.to_owned(),
            user_id: format!("factory-project:{}", record["id"].as_str()?),
        })
    }
}

#[derive(sqlx::FromRow)]
struct SavedVoice {
    provider: String,
    model: String,
}

#[derive(sqlx::FromRow)]
struct CredentialRow {
    provider: String,
    user_id: Option<String>,
    data: sqlx::types::Json<Value>,
}

struct ApiKey {
    provider: String,
    key: Option<String>,
}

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

fn key_for<'a>(keys: &'a [ApiKey], provider: &str) -> Option<&'a str> {
    let id = if provider == "openai" {
        "openai-codex"
    } else {
        provider
    };
    keys.iter()
        .find(|key| key.provider == id)
        .and_then(|key| key.key.as_deref())
        .filter(|key| !key.is_empty())
}

fn has_key(keys: &[ApiKey], provider: &str) -> bool {
    key_for(keys, provider).is_some()
}

fn query_factory_id(request: &Request) -> Option<String> {
    request
        .uri()
        .query()
        .and_then(|query| {
            form_urlencoded::parse(query.as_bytes())
                .find_map(|(key, value)| (key == "factoryId").then(|| value.into_owned()))
        })
        .filter(|id| !id.is_empty())
}

async fn resolve_scope(
    storage: &ProjectReads,
    auth: &RequestAuth,
    headers: &axum::http::HeaderMap,
    factory_id: Option<&str>,
) -> Result<Scope, Response> {
    let not_found = || {
        native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"factory_project_not_found"}),
            headers,
        )
    };
    let Some(id) = factory_id else {
        return Ok(Scope::user(auth));
    };
    let project = factory_projects::get(&storage.pool, &auth.org_id, id)
        .await
        .map_err(|_| internal_error(headers))?
        .ok_or_else(not_found)?;
    Scope::for_project(&project["project"], auth).ok_or_else(not_found)
}

pub(crate) async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    static SCHEMA_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _schema_guard = SCHEMA_LOCK.lock().await;
    sqlx::query("CREATE TABLE IF NOT EXISTS voice_settings (id uuid PRIMARY KEY, org_id text NOT NULL, user_id text NOT NULL, provider text NOT NULL, model text NOT NULL, updated_at timestamptz NOT NULL)")
        .execute(pool)
        .await?;
    sqlx::query("CREATE UNIQUE INDEX IF NOT EXISTS voice_settings_org_user_key ON voice_settings (org_id, user_id)")
        .execute(pool)
        .await?;
    sqlx::query("CREATE TABLE IF NOT EXISTS voice_live_mint_quota (org_id text NOT NULL, user_id text NOT NULL, reservation_id uuid PRIMARY KEY DEFAULT gen_random_uuid(), reserved_at timestamptz NOT NULL DEFAULT NOW(), committed_at timestamptz)")
        .execute(pool)
        .await?;
    sqlx::query("CREATE TABLE IF NOT EXISTS voice_live_mint_quota_slots (org_id text NOT NULL, user_id text NOT NULL, slot smallint NOT NULL, committed_at timestamptz, reservation_id uuid, reserved_until timestamptz, PRIMARY KEY (org_id, user_id, slot))")
        .execute(pool)
        .await?;
    sqlx::query(
        "ALTER TABLE voice_live_mint_quota_slots
            ADD COLUMN IF NOT EXISTS reservation_id uuid,
            ADD COLUMN IF NOT EXISTS reserved_until timestamptz",
    )
    .execute(pool)
    .await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS voice_live_mint_quota_scope_time ON voice_live_mint_quota (org_id, user_id, committed_at, reserved_at)")
        .execute(pool)
        .await?;
    sqlx::query("CREATE INDEX IF NOT EXISTS voice_live_mint_quota_reserved_time ON voice_live_mint_quota (reserved_at) WHERE committed_at IS NULL")
        .execute(pool)
        .await?;
    Ok(())
}

async fn saved_model(
    pool: &PgPool,
    scope: &Scope,
    headers: &axum::http::HeaderMap,
) -> Result<Option<&'static SttModel>, Response> {
    let saved = sqlx::query_as::<_, SavedVoice>(
        "SELECT provider, model FROM voice_settings WHERE org_id = $1 AND user_id = $2",
    )
    .bind(scope.org_id.as_str())
    .bind(scope.user_id.as_str())
    .fetch_optional(pool)
    .await;
    let saved = match saved {
        Ok(saved) => saved,
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("42P01") => None,
        Err(_) => return Err(unavailable(headers)),
    };
    saved
        .map(|saved| {
            find_model(&saved.provider, &saved.model).ok_or_else(|| {
                native_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({"error":"unsupported_voice_provider","message":"The saved voice provider or model is no longer supported. Choose a supported transcription model in Voice settings."}),
                    headers,
                )
            })
        })
        .transpose()
}

fn choice(entry: &SttModel) -> Value {
    json!({"provider":entry.provider,"model":entry.model})
}

fn settings_response(
    headers: &axum::http::HeaderMap,
    scope: &Scope,
    keys: &[ApiKey],
    saved: Option<&SttModel>,
) -> Response {
    let effective = match saved {
        Some(entry) => has_key(keys, entry.provider).then(|| choice(entry)),
        None => PROVIDERS
            .iter()
            .find(|(provider, _)| has_key(keys, provider))
            .and_then(|(provider, _)| default_model(provider))
            .map(choice),
    };
    native_json(
        StatusCode::OK,
        json!({
            "scope":scope.name,
            "selected":saved.map(choice),
            "canEdit":true,
            "effective":effective,
            "models":MODELS.iter().map(|entry| json!({"provider":entry.provider,"model":entry.model,"label":entry.label})).collect::<Vec<_>>(),
            "keys":PROVIDERS.iter().map(|(provider, env_var)| json!({"provider":provider,"envVar":env_var,"saved":has_key(keys, provider),"fromEnv":false})).collect::<Vec<_>>()
        }),
        headers,
    )
}

fn validate_body(value: &Value) -> Result<Option<&'static SttModel>, ()> {
    let object = value.as_object().ok_or(())?;
    if object
        .get("factoryId")
        .is_some_and(|id| id.as_str().is_none_or(str::is_empty))
    {
        return Err(());
    }
    match object.get("provider") {
        Some(Value::Null) => Ok(None),
        Some(Value::String(provider)) if !provider.is_empty() => {
            let model = object
                .get("model")
                .and_then(Value::as_str)
                .filter(|model| !model.is_empty())
                .ok_or(())?;
            find_model(provider, model).map(Some).ok_or(())
        }
        _ => Err(()),
    }
}

fn bad_voice_body(headers: &axum::http::HeaderMap) -> Response {
    user_error(headers, BAD_BODY)
}

fn user_error(headers: &axum::http::HeaderMap, message: &str) -> Response {
    native_json(StatusCode::BAD_REQUEST, json!({"error":message}), headers)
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

pub(super) fn internal_error(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal Server Error"}),
        headers,
    )
}

pub(super) async fn settings(storage: &ProjectReads, method: Method, request: Request) -> Response {
    let headers = request.headers().clone();
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                &headers,
            );
        }
    };
    let (factory_id, body) = if method == Method::GET {
        (query_factory_id(&request), None)
    } else {
        let bytes = match axum::body::to_bytes(request.into_body(), MAX_SETTINGS_BODY_BYTES).await {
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
    let update = match body.as_ref().map(validate_body) {
        Some(Err(())) => return bad_voice_body(&headers),
        Some(Ok(update)) => update,
        None => None,
    };
    let scope = match resolve_scope(storage, &auth, &headers, factory_id.as_deref()).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let pool = &storage.pool;
    let stored = match (body.is_some(), update) {
        (true, Some(entry)) => {
            let written = sqlx::query("INSERT INTO voice_settings (id, org_id, user_id, provider, model, updated_at) VALUES (gen_random_uuid(), $1, $2, $3, $4, NOW()) ON CONFLICT (org_id, user_id) DO UPDATE SET provider = EXCLUDED.provider, model = EXCLUDED.model, updated_at = NOW()")
                .bind(scope.org_id.as_str())
                .bind(scope.user_id.as_str())
                .bind(entry.provider)
                .bind(entry.model)
                .execute(pool)
                .await;
            if written.is_err() {
                return unavailable(&headers);
            }
            Some(entry)
        }
        (true, None) => {
            if sqlx::query("DELETE FROM voice_settings WHERE org_id = $1 AND user_id = $2")
                .bind(scope.org_id.as_str())
                .bind(scope.user_id.as_str())
                .execute(pool)
                .await
                .is_err()
            {
                return unavailable(&headers);
            }
            None
        }
        (false, _) => match saved_model(pool, &scope, &headers).await {
            Ok(saved) => saved,
            Err(response) => return response,
        },
    };
    let keys = match api_keys(pool, &storage.sandbox_env_key, &scope, &headers).await {
        Ok(keys) => keys,
        Err(response) => return response,
    };
    settings_response(&headers, &scope, &keys, stored)
}

struct Selection {
    entry: &'static SttModel,
    api_key: String,
    rate_key: String,
    scope: Scope,
}

async fn selection(
    storage: &ProjectReads,
    auth: &RequestAuth,
    headers: &axum::http::HeaderMap,
    factory_id: Option<&str>,
) -> Result<Selection, Response> {
    let scope = resolve_scope(storage, auth, headers, factory_id).await?;
    selection_in(storage, headers, scope).await
}

async fn selection_in(
    storage: &ProjectReads,
    headers: &axum::http::HeaderMap,
    scope: Scope,
) -> Result<Selection, Response> {
    let saved = saved_model(&storage.pool, &scope, headers).await?;
    let keys = api_keys(&storage.pool, &storage.sandbox_env_key, &scope, headers).await?;
    let missing = |provider: Option<&str>| {
        selection_error(
            headers,
            provider.map_or_else(
                || ANY_KEY_HINT.to_owned(),
                |provider| format!("{NO_KEY_PREFIX}{provider}{NO_KEY_SUFFIX}"),
            ),
        )
    };
    match saved {
        Some(entry) => key_for(&keys, entry.provider)
            .map(|api_key| Selection {
                entry,
                api_key: api_key.to_owned(),
                rate_key: rate_key(&scope),
                scope: scope.clone(),
            })
            .ok_or_else(|| missing(Some(entry.provider))),
        None => PROVIDERS
            .iter()
            .find_map(|(provider, _)| {
                let api_key = key_for(&keys, provider)?;
                Some(Selection {
                    entry: default_model(provider)?,
                    api_key: api_key.to_owned(),
                    rate_key: rate_key(&scope),
                    scope: scope.clone(),
                })
            })
            .ok_or_else(|| missing(None)),
    }
}

fn rate_key(scope: &Scope) -> String {
    format!("{}:{}", scope.org_id, scope.user_id)
}

fn selection_error(headers: &axum::http::HeaderMap, message: String) -> Response {
    user_error(headers, &message)
}

struct RateHit {
    at: Instant,
    reservation: Option<u64>,
}

type Hits = HashMap<String, Vec<RateHit>>;

struct RateReservation {
    key: String,
    id: u64,
    committed: bool,
}

impl RateReservation {
    fn commit(mut self) {
        let mut hits = rate_hits().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entries) = hits.get_mut(&self.key)
            && let Some(hit) = entries
                .iter_mut()
                .find(|hit| hit.reservation == Some(self.id))
        {
            hit.at = Instant::now();
            hit.reservation = None;
        }
        self.committed = true;
    }
}

impl Drop for RateReservation {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut hits = rate_hits().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entries) = hits.get_mut(&self.key) {
            entries.retain(|hit| hit.reservation != Some(self.id));
            if entries.is_empty() {
                hits.remove(&self.key);
            }
        }
    }
}

fn rate_hits() -> &'static Mutex<Hits> {
    static HITS: LazyLock<Mutex<Hits>> = LazyLock::new(|| Mutex::new(Hits::new()));
    &HITS
}

fn rate_reservation_id() -> u64 {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

fn prune_rate_hits(hits: &mut Hits, key: &str, now: Instant) -> Option<u64> {
    let (empty, retry_after) = match hits.get_mut(key) {
        Some(entries) => {
            entries.retain(|hit| {
                hit.reservation.is_some() || now.duration_since(hit.at) < RATE_WINDOW
            });
            let retry_after = (entries.len() >= VOICE_REQUESTS_PER_MINUTE)
                .then(|| entries.iter().map(|hit| hit.at).min())
                .flatten()
                .map(|at| {
                    (RATE_WINDOW
                        .saturating_sub(now.duration_since(at))
                        .as_millis() as u64)
                        .div_ceil(1000)
                        .max(1)
                });
            (entries.is_empty(), retry_after)
        }
        None => (false, None),
    };
    if empty {
        hits.remove(key);
    }
    retry_after
}

fn rate_available(key: &str) -> Option<u64> {
    let mut hits = rate_hits().lock().unwrap_or_else(PoisonError::into_inner);
    prune_rate_hits(&mut hits, key, Instant::now())
}

fn reserve_rate_limit(key: &str) -> Result<RateReservation, u64> {
    let mut hits = rate_hits().lock().unwrap_or_else(PoisonError::into_inner);
    let now = Instant::now();
    if let Some(retry_after) = prune_rate_hits(&mut hits, key, now) {
        return Err(retry_after);
    }
    let id = rate_reservation_id();
    hits.entry(key.to_owned()).or_default().push(RateHit {
        at: now,
        reservation: Some(id),
    });
    Ok(RateReservation {
        key: key.to_owned(),
        id,
        committed: false,
    })
}

fn rate_limit(key: &str, take: bool) -> Option<u64> {
    if take {
        return reserve_rate_limit(key)
            .map(|reservation| reservation.commit())
            .err();
    }
    rate_available(key)
}

fn rate_limited_response(retry_after: u64) -> Response {
    let retry_after = retry_after.to_string();
    let mut response = native_json(
        StatusCode::TOO_MANY_REQUESTS,
        json!({"error":"voice_rate_limited"}),
        &axum::http::HeaderMap::new(),
    );
    if let Ok(value) = HeaderValue::from_str(&retry_after) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

fn rate_limited(key: &str, take: bool) -> Option<Response> {
    rate_limit(key, take).map(rate_limited_response)
}

async fn transcribe(
    AxumState(_original): AxumState<super::Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                &headers,
            );
        }
    };
    let mime_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    if !mime_type.trim().to_ascii_lowercase().starts_with("audio/") {
        return native_json(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            json!({"error":"Expected an audio recording."}),
            &headers,
        );
    }
    let selection = match selection(
        &storage,
        &auth,
        &headers,
        query_factory_id(&request).as_deref(),
    )
    .await
    {
        Ok(selection) => selection,
        Err(response) => return response,
    };
    let mut reservation = match reserve_persistent_rate_limit(&storage.pool, &selection.scope).await
    {
        Ok(reservation) => reservation,
        Err(PersistentReserveError::Limited(retry_after)) => {
            return cors(rate_limited_response(retry_after), &headers);
        }
        Err(PersistentReserveError::Storage) => return unavailable(&headers),
    };
    let body = match axum::body::to_bytes(request.into_body(), MAX_TRANSCRIBE_AUDIO_BYTES).await {
        Ok(bytes) => bytes,
        Err(_) => return too_long(&headers),
    };
    if body.is_empty() {
        return user_error(&headers, "Recording is empty.");
    }
    let entry = selection.entry;
    let text = provider::transcribe(
        &storage.provider_check_client,
        entry.resolver,
        &selection.api_key,
        entry.model,
        &body,
        audio_filetype(&mime_type),
        None,
    )
    .await;
    match text {
        Ok(text) => {
            if reservation.commit().await.is_err() {
                return unavailable(&headers);
            }
            native_json(
                StatusCode::OK,
                json!({"text":text,"provider":entry.provider,"model":entry.model}),
                &headers,
            )
        }
        Err(failure) => native_json(
            StatusCode::BAD_GATEWAY,
            json!({"error":format!("Transcription failed: {}.", failure.reason())}),
            &headers,
        ),
    }
}

async fn live_session(
    AxumState(_original): AxumState<super::Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                &headers,
            );
        }
    };
    let selection = match selection(
        &storage,
        &auth,
        &headers,
        query_factory_id(&request).as_deref(),
    )
    .await
    {
        Ok(selection) => selection,
        Err(response) => return response,
    };
    let Some(realtime_model) = selection.entry.realtime_model else {
        return native_json(StatusCode::OK, json!({"mode":"batch"}), &headers);
    };
    let mut reservation = match reserve_persistent_rate_limit(&storage.pool, &selection.scope).await
    {
        Ok(reservation) => reservation,
        Err(PersistentReserveError::Limited(retry_after)) => {
            return cors(rate_limited_response(retry_after), &headers);
        }
        Err(PersistentReserveError::Storage) => return unavailable(&headers),
    };
    let minted = provider::mint(
        &storage.provider_check_client,
        &selection.api_key,
        realtime_model,
    )
    .await;
    match minted {
        provider::Mint::Live(token, expires_at) => {
            if reservation.commit().await.is_err() {
                return unavailable(&headers);
            }
            let mut response = native_json(
                StatusCode::OK,
                json!({"mode":"live","url":provider::realtime_url(realtime_model),"token":token,"expiresAt":expires_at}),
                &headers,
            );
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        provider::Mint::RejectedKey(reason) => {
            if reservation.release().await.is_err() {
                return unavailable(&headers);
            }
            native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":format!("Transcription failed: {reason}.")}),
                &headers,
            )
        }
        provider::Mint::Batch => {
            if reservation.release().await.is_err() {
                return unavailable(&headers);
            }
            native_json(StatusCode::OK, json!({"mode":"batch"}), &headers)
        }
    }
}

pub(super) fn too_long(headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::PAYLOAD_TOO_LARGE,
        json!({"error":"Recording is too long to transcribe."}),
        headers,
    )
}

fn cors(mut response: Response, headers: &axum::http::HeaderMap) -> Response {
    super::factory_health::add_cors(headers, response.headers_mut());
    response
}

#[cfg(test)]
#[path = "factory-web-voice-tests.rs"]
mod tests;
