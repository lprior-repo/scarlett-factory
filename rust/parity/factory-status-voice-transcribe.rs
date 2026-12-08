//! Native `POST /web/voice/transcribe` and `POST /web/voice/live-session` (`routes/voice.js:177-242`).
//!
//! Source: node_modules/@mastra/factory/dist/routes/voice.js (selection 69-129, transcribe 177-210,
//! live-session 211-242), voice/transcription.js (`chooseSTTModel` 79-95, failure reasons 99-106),
//! voice/rate-limit.js (20 requests per minute), voice/realtime.js (Mistral client sessions), and
//! node_modules/@mastra/code-sdk/dist/voice/{stt-registry,transcribe}.js (provider transports).

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

use super::{
    ApiKey, MODELS, PROVIDERS, ProjectReads, SavedVoice, Scope, SttModel, api_keys, ensure_schema,
    factory_scope, native_json, query_factory_id, unavailable,
};

/// `MAX_TRANSCRIBE_AUDIO_BYTES` (voice/transcription.js:8).
const MAX_AUDIO_BYTES: usize = 8_388_608;
/// The code-sdk transcriber's overall race and per-request timeout (code-sdk voice/transcribe.js:5).
const STT_TIMEOUT: Duration = Duration::from_secs(60);
/// `MINT_TIMEOUT_MS` (voice/realtime.js:5).
const MINT_TIMEOUT: Duration = Duration::from_secs(10);
const MISTRAL_BASE_URL: &str = "https://api.mistral.ai/v1";
const REALTIME_URL: &str = "wss://api.mistral.ai/v1/audio/transcriptions/realtime";
const DEEPGRAM_BASE_URL: &str = "https://api.deepgram.com/v1";
const MULTIPART_BOUNDARY: &str = "ScarlettVoiceBoundary4c1e8f";

/// `VOICE_REQUESTS_PER_MINUTE` and `WINDOW_MS` (voice/rate-limit.js:1-2). Local mode has one
/// settings key (`local`/`local`), so one sliding window covers every voice request.
const VOICE_REQUESTS_PER_MINUTE: usize = 20;
const VOICE_WINDOW: Duration = Duration::from_secs(60);
static VOICE_HITS: Mutex<Vec<Instant>> = Mutex::new(Vec::new());

/// A chosen speech-to-text model and the key it runs with (`chooseSTTModel`).
struct Selection {
    provider: &'static str,
    model: &'static str,
    api_key: String,
}

/// Why a transcription failed, mirroring `classifyProviderError` and `PROVIDER_FAILURES`.
#[derive(Clone, Copy)]
enum Failure {
    Timeout,
    Auth,
    Quota,
    RateLimited,
    Unavailable,
    Other,
}

impl Failure {
    fn from_status(status: u16) -> Self {
        match status {
            401 | 403 => Self::Auth,
            402 => Self::Quota,
            429 => Self::RateLimited,
            408 | 504 => Self::Timeout,
            s if s >= 500 => Self::Unavailable,
            _ => Self::Other,
        }
    }

    fn from_transport(error: &reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Other
        }
    }

    fn reason(self) -> &'static str {
        match self {
            Self::Timeout => "speech-to-text timed out",
            Self::Auth => "the speech-to-text provider rejected the API key",
            Self::Quota => "the speech-to-text provider account is out of credit",
            Self::RateLimited => {
                "the speech-to-text provider is rate limiting requests, try again shortly"
            }
            Self::Unavailable => "the speech-to-text provider is unavailable, try again shortly",
            Self::Other => "the speech-to-text provider returned an error",
        }
    }
}

#[derive(Clone, Copy)]
enum Limit {
    Check,
    Take,
}

pub(super) async fn transcribe(storage: &ProjectReads, request: Request) -> Response {
    let mime = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if !mime.trim().to_ascii_lowercase().starts_with("audio/") {
        return native_json(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            json!({"error":"Expected an audio recording."}),
            request.headers(),
        );
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let selection = match select(storage, headers, query_factory_id(&parts.uri)).await {
        Ok(selection) => selection,
        Err(response) => return response,
    };
    if let Some(response) = limit(Limit::Take, headers) {
        return response;
    }
    let audio = match axum::body::to_bytes(body, MAX_AUDIO_BYTES).await {
        Ok(audio) => audio,
        Err(_) => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Recording is too long to transcribe."}),
                headers,
            );
        }
    };
    if audio.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Recording is empty."}),
            headers,
        );
    }
    let outcome = tokio::time::timeout(
        STT_TIMEOUT,
        transcribe_audio(&storage.provider_check_client, &selection, &mime, &audio),
    )
    .await
    .unwrap_or(Err(Failure::Timeout));
    match outcome {
        Ok(text) => native_json(
            StatusCode::OK,
            json!({"text":text,"provider":selection.provider,"model":selection.model}),
            headers,
        ),
        Err(failure) => failure_response(failure, headers),
    }
}

pub(super) async fn live_session(storage: &ProjectReads, request: Request) -> Response {
    let (parts, _body) = request.into_parts();
    let headers = &parts.headers;
    let selection = match select(storage, headers, query_factory_id(&parts.uri)).await {
        Ok(selection) => selection,
        Err(response) => return response,
    };
    if let Some(response) = limit(Limit::Check, headers) {
        return response;
    }
    let Some(realtime_model) = realtime_model(selection.provider, selection.model) else {
        return native_json(StatusCode::OK, json!({"mode":"batch"}), headers);
    };
    match mint_realtime(
        &storage.provider_check_client,
        &selection.api_key,
        realtime_model,
    )
    .await
    {
        Mint::Session { token, expires_at } => {
            if let Some(response) = limit(Limit::Take, headers) {
                return response;
            }
            let url = format!(
                "{REALTIME_URL}?model={}",
                encode_uri_component(realtime_model)
            );
            let mut response = native_json(
                StatusCode::OK,
                json!({"mode":"live","url":url,"token":token,"expiresAt":expires_at}),
                headers,
            );
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        // `keyCannotTranscribe` (voice/realtime.js): a rejected key or an exhausted account is a
        // 502; every other mint failure degrades to batch transcription.
        Mint::Rejected(401) => failure_response(Failure::Auth, headers),
        Mint::Rejected(402) => failure_response(Failure::Quota, headers),
        Mint::Rejected(_) | Mint::Failed => {
            native_json(StatusCode::OK, json!({"mode":"batch"}), headers)
        }
    }
}

/// The request's selection (`#selection` in voice.js:117-129): factory scope, saved settings, key.
async fn select(
    storage: &ProjectReads,
    headers: &axum::http::HeaderMap,
    factory_id: Option<String>,
) -> Result<Selection, Response> {
    let scope = match factory_id {
        None => Scope::user(),
        Some(id) => factory_scope(storage, headers, &id).await?,
    };
    ensure_schema(&storage.pool)
        .await
        .map_err(|_| unavailable(headers))?;
    let saved = sqlx::query_as::<_, SavedVoice>(
        "SELECT provider, model FROM voice_settings WHERE org_id = $1 AND user_id = $2",
    )
    .bind(scope.org_id.as_str())
    .bind(scope.user_id.as_str())
    .fetch_optional(&storage.pool)
    .await
    .map_err(|_| unavailable(headers))?;
    // Local mode resolves keys at every scope (`localVoiceCaller`): the user's rows first, then shared rows.
    let mut keys = api_keys(
        &storage.pool,
        &storage.sandbox_env_key,
        &Scope::user(),
        headers,
    )
    .await?;
    keys.extend(
        api_keys(
            &storage.pool,
            &storage.sandbox_env_key,
            &Scope::shared(),
            headers,
        )
        .await?,
    );
    choose(saved, &keys)
        .map_err(|message| native_json(StatusCode::BAD_REQUEST, json!({"error":message}), headers))
}

/// `chooseSTTModel`: a saved, valid choice must have a key (no silent switch); otherwise the first
/// registry provider with a key wins, using that provider's default model.
fn choose(saved: Option<SavedVoice>, keys: &[ApiKey]) -> Result<Selection, String> {
    let saved_entry = saved.and_then(|saved| {
        MODELS
            .iter()
            .find(|entry| entry.provider == saved.provider && entry.model == saved.model)
    });
    if let Some(entry) = saved_entry {
        return selection(entry, keys).ok_or_else(|| {
            format!(
                "Voice input needs a {} API key. Add one or pick another model in Settings → Models → Voice input.",
                entry.provider
            )
        });
    }
    MODELS
        .iter()
        .find_map(|entry| selection(entry, keys))
        .ok_or_else(|| {
            "Voice input needs a speech-to-text API key (for example OpenAI or Mistral). Add one in Settings → Models → Voice input.".to_owned()
        })
}

/// A registry model paired with the key its provider resolves to, when there is one.
fn selection(entry: &SttModel, keys: &[ApiKey]) -> Option<Selection> {
    stored_key(keys, entry.provider).map(|api_key| Selection {
        provider: entry.provider,
        model: entry.model,
        api_key,
    })
}

/// `resolveSTTApiKey`: the provider's environment variable (trimmed), else its stored `api_key`.
/// The stored key is looked up under the credential id (`getCredentialProviderId`), so OpenAI's
/// lives under `openai-codex`.
fn stored_key(keys: &[ApiKey], provider: &str) -> Option<String> {
    let credential_id = factory_turn::provider_ids::get_credential_provider_id(provider);
    let env_var = PROVIDERS
        .iter()
        .find(|(id, _)| *id == provider)
        .map(|(_, var)| *var)?;
    std::env::var(env_var)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            keys.iter()
                .filter(|key| key.provider == credential_id)
                .find_map(|key| key.key.as_deref().filter(|value| !value.is_empty()))
                .map(str::to_owned)
        })
}

fn limit(kind: Limit, headers: &HeaderMap) -> Option<Response> {
    let now = Instant::now();
    let mut hits = VOICE_HITS.lock().unwrap_or_else(PoisonError::into_inner);
    hits.retain(|at| now.saturating_duration_since(*at) < VOICE_WINDOW);
    if hits.len() < VOICE_REQUESTS_PER_MINUTE {
        if matches!(kind, Limit::Take) {
            hits.push(now);
        }
        return None;
    }
    let oldest = hits.first().copied().unwrap_or(now);
    let remaining_ms = (oldest + VOICE_WINDOW)
        .saturating_duration_since(now)
        .as_millis();
    let retry_after = remaining_ms.div_ceil(1000).max(1);
    let mut response = native_json(
        StatusCode::TOO_MANY_REQUESTS,
        json!({"error":"voice_rate_limited"}),
        headers,
    );
    if let Ok(value) = HeaderValue::from_str(&retry_after.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    Some(response)
}

fn failure_response(failure: Failure, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_GATEWAY,
        json!({"error": format!("Transcription failed: {}.", failure.reason())}),
        headers,
    )
}

/// The `audioFiletype` mapping of the request's MIME type (voice/transcription.js:23-26).
fn audio_filetype(mime: &str) -> &'static str {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "audio/webm" | "video/webm" => "webm",
        "audio/mp4" | "audio/x-m4a" | "audio/m4a" => "m4a",
        "video/mp4" => "mp4",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/ogg" => "ogg",
        _ => "webm",
    }
}

/// The OpenAI-compatible base URL for a provider (code-sdk stt-registry.js), or the lab's override.
fn compatible_base(provider: &str) -> Option<String> {
    let default = match provider {
        "openai" => "https://api.openai.com/v1",
        "groq" => "https://api.groq.com/openai/v1",
        "alibaba" => "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        "alibaba-cn" => "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "scaleway" => "https://api.scaleway.ai/v1",
        "nvidia" => "https://integrate.api.nvidia.com/v1",
        "nearai" => "https://cloud-api.near.ai/v1",
        "evroc" => "https://models.think.evroc.com/v1",
        _ => return None,
    };
    Some(provider_base(provider, default))
}

/// The base URL a provider's requests go to. Under the disposable parity database guard the
/// `SCARLETT_PARITY_STT_BASE_<PROVIDER>` variable replaces the default, so the lab can point the
/// same requests at a local fake; `main.rs` refuses to start without that guard.
fn provider_base(provider: &str, default: &str) -> String {
    if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return default.to_owned();
    }
    let name = format!(
        "SCARLETT_PARITY_STT_BASE_{}",
        provider.replace('-', "_").to_ascii_uppercase()
    );
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| default.to_owned())
}

fn realtime_model(provider: &str, model: &str) -> Option<&'static str> {
    match (provider, model) {
        ("mistral", "voxtral-mini-latest") => Some("voxtral-mini-transcribe-realtime-3"),
        _ => None,
    }
}

async fn transcribe_audio(
    client: &reqwest::Client,
    selection: &Selection,
    mime: &str,
    audio: &Bytes,
) -> Result<String, Failure> {
    let key = selection.api_key.as_str();
    let model = selection.model;
    if selection.provider == "deepgram" {
        let url = format!(
            "{}/listen?model={}",
            provider_base("deepgram", DEEPGRAM_BASE_URL),
            encode_uri_component(model)
        );
        let body = audio.clone();
        let bytes = send_with_retry(1, || {
            client
                .post(&url)
                .header(header::AUTHORIZATION, format!("Token {key}"))
                .header(header::CONTENT_TYPE, "deepgram/audio+video")
                .body(body.clone())
        })
        .await?;
        return deepgram_transcript(&bytes);
    }
    // Mistral's SDK makes no retry; the OpenAI SDK retries once (code-sdk transcribe.js:6).
    let (base, attempts) = if selection.provider == "mistral" {
        (
            format!(
                "{}/audio/transcriptions",
                provider_base("mistral", MISTRAL_BASE_URL)
            ),
            1,
        )
    } else {
        let base = compatible_base(selection.provider).ok_or(Failure::Other)?;
        (format!("{base}/audio/transcriptions"), 2)
    };
    let (content_type, body) = multipart_body(
        model,
        selection.provider == "mistral",
        audio_filetype(mime),
        audio,
    );
    let bytes = send_with_retry(attempts, || {
        client
            .post(&base)
            .header(header::AUTHORIZATION, format!("Bearer {key}"))
            .header(header::CONTENT_TYPE, content_type.as_str())
            .body(body.clone())
    })
    .await?;
    text_field(&bytes)
}

/// Sends a request up to `attempts` times with the OpenAI SDK's retry rules (`client.js:371-476`):
/// any transport failure, or a response `shouldRetry` accepts, is retried after `retryRequest`'s
/// delay (`client.js:580-608`).
async fn send_with_retry(
    attempts: u32,
    build: impl Fn() -> reqwest::RequestBuilder,
) -> Result<Bytes, Failure> {
    for attempt in 0..attempts {
        let last = attempt + 1 == attempts;
        let delay = match build().send().await {
            Ok(response) if response.status().is_success() => {
                return response
                    .bytes()
                    .await
                    .map_err(|error| Failure::from_transport(&error));
            }
            Ok(response) => {
                if last || !should_retry(&response) {
                    return Err(Failure::from_status(response.status().as_u16()));
                }
                retry_delay(response.headers(), attempt)
            }
            Err(error) => {
                if last {
                    return Err(Failure::from_transport(&error));
                }
                default_backoff(attempt)
            }
        };
        tokio::time::sleep(delay).await;
    }
    Err(Failure::Other)
}

/// `shouldRetry` (client.js:558-579): an explicit `x-should-retry` wins, else 408/409/429/5xx.
fn should_retry(response: &reqwest::Response) -> bool {
    match header_text(response.headers(), "x-should-retry") {
        Some("true") => true,
        Some("false") => false,
        _ => {
            let status = response.status().as_u16();
            matches!(status, 408 | 409 | 429) || status >= 500
        }
    }
}

/// `retryRequest` delay (client.js:581-606): `retry-after-ms`, then `retry-after` (seconds or an
/// HTTP date), else the default backoff. `attempt` is the SDK's `numRetries`.
fn retry_delay(headers: &HeaderMap, attempt: u32) -> Duration {
    let mut millis = header_text(headers, "retry-after-ms").and_then(js_parse_float);
    if let Some(raw) = header_text(headers, "retry-after")
        && millis.is_none_or(|value| value == 0.0)
    {
        millis = Some(match js_parse_float(raw) {
            Some(seconds) => seconds * 1000.0,
            None => chrono::DateTime::parse_from_rfc2822(raw).map_or(f64::NAN, |date| {
                (date.timestamp_millis() - chrono::Utc::now().timestamp_millis()) as f64
            }),
        });
    }
    match millis {
        Some(ms) => timer_delay(ms),
        None => default_backoff(attempt),
    }
}

/// `calculateDefaultRetryTimeoutMillis` (client.js:610-618): 0.5s doubling, capped at 8s, with
/// up to 25% jitter.
fn default_backoff(attempt: u32) -> Duration {
    let seconds = (0.5 * 2f64.powi(attempt as i32)).min(8.0);
    let jitter = 1.0 - jitter_fraction() * 0.25;
    timer_delay(seconds * jitter * 1000.0)
}

/// Node's `setTimeout` clamp: a delay outside `[1, 2147483647]` (including NaN) fires after 1ms.
fn timer_delay(ms: f64) -> Duration {
    if (1.0..=2_147_483_647.0).contains(&ms) {
        Duration::from_secs_f64(ms / 1000.0)
    } else {
        Duration::from_millis(1)
    }
}

/// A uniform value in `[0, 1)` without a random-number dependency.
fn jitter_fraction() -> f64 {
    use std::hash::{BuildHasher, Hasher};
    let hash = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    (hash >> 11) as f64 / (1u64 << 53) as f64
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)?
        .to_str()
        .ok()
        .filter(|value| !value.is_empty())
}

/// JavaScript `parseFloat`: the longest numeric prefix after leading whitespace, else `None` (NaN).
fn js_parse_float(raw: &str) -> Option<f64> {
    let text = raw.trim_start();
    let (sign, rest) = match text.as_bytes().first() {
        Some(b'-') => (-1.0, &text[1..]),
        Some(b'+') => (1.0, &text[1..]),
        _ => (1.0, text),
    };
    if rest.starts_with("Infinity") {
        return Some(sign * f64::INFINITY);
    }
    let bytes = rest.as_bytes();
    let digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let int_len = digits(0);
    let mut end = int_len;
    let mut frac_len = 0;
    if bytes.get(end) == Some(&b'.') {
        frac_len = digits(end + 1);
        if int_len + frac_len == 0 {
            return None;
        }
        end += 1 + frac_len;
    }
    if int_len + frac_len == 0 {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let exp_start = end + 1 + usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exp_len = digits(exp_start);
        if exp_len > 0 {
            end = exp_start + exp_len;
        }
    }
    rest[..end].parse::<f64>().ok().map(|value| sign * value)
}

/// The multipart form the original SDKs send. OpenAI-compatible providers get `model` then the file
/// part; `new File([...], name)` carries no type, so the file part is `application/octet-stream`.
/// Mistral's SDK also sends `diarize=false` before the file and `stream=false` after it.
fn multipart_body(model: &str, mistral: bool, filetype: &str, audio: &[u8]) -> (String, Bytes) {
    let mut head = format!(
        "--{MULTIPART_BOUNDARY}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n"
    );
    if mistral {
        head.push_str(&format!(
            "--{MULTIPART_BOUNDARY}\r\nContent-Disposition: form-data; name=\"diarize\"\r\n\r\nfalse\r\n"
        ));
    }
    head.push_str(&format!(
        "--{MULTIPART_BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.{filetype}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
    ));
    let mut body = Vec::with_capacity(head.len() + audio.len() + 128);
    body.extend_from_slice(head.as_bytes());
    body.extend_from_slice(audio);
    body.extend_from_slice(b"\r\n");
    if mistral {
        body.extend_from_slice(
            format!(
                "--{MULTIPART_BOUNDARY}\r\nContent-Disposition: form-data; name=\"stream\"\r\n\r\nfalse\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{MULTIPART_BOUNDARY}--\r\n").as_bytes());
    (
        format!("multipart/form-data; boundary={MULTIPART_BOUNDARY}"),
        Bytes::from(body),
    )
}

/// `normalizeTranscript`: the trimmed `text` of an OpenAI-style response; a missing field is a
/// failed call (the SDK's `.text` is undefined).
fn text_field(bytes: &[u8]) -> Result<String, Failure> {
    serde_json::from_slice::<Value>(bytes)
        .ok()
        .and_then(|value| {
            value
                .get("text")
                .and_then(Value::as_str)
                .map(|text| text.trim().to_owned())
        })
        .ok_or(Failure::Other)
}

/// Deepgram's first channel alternative transcript (`@mastra/voice-deepgram` listen).
fn deepgram_transcript(bytes: &[u8]) -> Result<String, Failure> {
    let value = serde_json::from_slice::<Value>(bytes).map_err(|_| Failure::Other)?;
    Ok(value
        .pointer("/results/channels/0/alternatives/0/transcript")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned())
}

enum Mint {
    Session { token: String, expires_at: String },
    Rejected(u16),
    Failed,
}

async fn mint_realtime(client: &reqwest::Client, api_key: &str, model: &str) -> Mint {
    let body = json!({"purpose":"realtime","model":model}).to_string();
    let response = client
        .post(format!(
            "{}/client/sessions",
            provider_base("mistral", MISTRAL_BASE_URL)
        ))
        .header(header::AUTHORIZATION, format!("Bearer {api_key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)
        .timeout(MINT_TIMEOUT)
        .send()
        .await;
    let Ok(response) = response else {
        return Mint::Failed;
    };
    if !response.status().is_success() {
        return Mint::Rejected(response.status().as_u16());
    }
    let Ok(bytes) = response.bytes().await else {
        return Mint::Failed;
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return Mint::Failed;
    };
    let secret = value.get("client_secret");
    let token = secret
        .and_then(|secret| secret.get("value"))
        .and_then(Value::as_str);
    let expires_at = secret
        .and_then(|secret| secret.get("expires_at"))
        .and_then(Value::as_str);
    match (token, expires_at) {
        (Some(token), Some(expires_at)) if !token.is_empty() && !expires_at.is_empty() => {
            Mint::Session {
                token: token.to_owned(),
                expires_at: expires_at.to_owned(),
            }
        }
        _ => Mint::Failed,
    }
}

/// `encodeURIComponent`, used for the realtime URL's model query value.
fn encode_uri_component(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::compatible_base;

    /// The default base URLs must equal the code-sdk registry (`stt-registry.js:31-107`).
    #[test]
    fn default_provider_bases_match_the_code_sdk_registry() {
        let expected = [
            ("openai", "https://api.openai.com/v1"),
            ("groq", "https://api.groq.com/openai/v1"),
            (
                "alibaba",
                "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
            ),
            (
                "alibaba-cn",
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
            ),
            ("scaleway", "https://api.scaleway.ai/v1"),
            ("nvidia", "https://integrate.api.nvidia.com/v1"),
            ("nearai", "https://cloud-api.near.ai/v1"),
            ("evroc", "https://models.think.evroc.com/v1"),
        ];
        for (provider, base) in expected {
            assert_eq!(compatible_base(provider).as_deref(), Some(base));
        }
        assert_eq!(compatible_base("mistral"), None);
    }
}
