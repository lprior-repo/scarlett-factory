#![forbid(unsafe_code)]
use rig_reqwest::reqwest;

use std::time::Duration;

use scarlett_core::contracts::provider_error::{ProviderFailureKind, classify_provider_error};
use serde_json::{Value, json};

#[path = "factory-web-voice-provider-multipart.rs"]
mod multipart;
#[cfg(test)]
#[path = "factory-web-voice-provider-loopback.rs"]
mod multipart_loopback;

const STT_TIMEOUT: Duration = Duration::from_secs(60);
const STT_MAX_RETRIES: u8 = 1;
const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
const DEEPGRAM_LISTEN_URL: &str = "https://api.deepgram.com/v1/listen";
const CLIENT_SESSIONS_URL: &str = "https://api.mistral.ai/v1/client/sessions";
const MISTRAL_TRANSCRIPTIONS_URL: &str = "https://api.mistral.ai/v1/audio/transcriptions";
const REALTIME_URL: &str = "wss://api.mistral.ai/v1/audio/transcriptions/realtime";
const MINT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Resolver {
    OpenAi,
    OpenAiCompatible(&'static str),
    Deepgram,
    Mistral,
}

#[derive(Debug, PartialEq)]
pub(super) struct Failure(pub(super) Value);

impl Failure {
    fn unknown() -> Self {
        Self(json!({"name": "Error"}))
    }

    fn connection(message: &str) -> Self {
        Self(json!({"name": "Error", "message": message, "cause": {}}))
    }

    pub(super) fn reason(&self) -> &'static str {
        match classify_provider_error(&self.0) {
            ProviderFailureKind::Auth => "the speech-to-text provider rejected the API key",
            ProviderFailureKind::Quota => "the speech-to-text provider account is out of credit",
            ProviderFailureKind::RateLimited => {
                "the speech-to-text provider is rate limiting requests, try again shortly"
            }
            ProviderFailureKind::Timeout => "speech-to-text timed out",
            ProviderFailureKind::Unavailable => {
                "the speech-to-text provider is unavailable, try again shortly"
            }
            _ => "the speech-to-text provider returned an error",
        }
    }
}

pub(super) fn connection(error: &reqwest::Error) -> Failure {
    Failure::connection(if error.is_timeout() {
        "Request timed out."
    } else {
        "Connection error."
    })
}

pub(super) fn status_error(status: u16, body: &str, retry_header: Option<&str>) -> Option<Failure> {
    let should_retry = match retry_header {
        Some("true") => true,
        Some("false") => false,
        _ => matches!(status, 408 | 409 | 429) || status >= 500,
    };
    if should_retry {
        return None;
    }
    let parsed = serde_json::from_str::<Value>(body).ok();
    let error = parsed
        .as_ref()
        .and_then(|parsed| parsed.get("error"))
        .filter(|error| !error.is_null())
        .cloned();
    let message = error
        .as_ref()
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| parsed.as_ref().map(Value::to_string))
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| format!("{status} status code (no body)"));
    let mut object = json!({"name": "Error", "message": message, "statusCode": status});
    if let Some(error) = error {
        for key in ["code", "type"] {
            if let Some(value) = error.get(key).filter(|value| !value.is_null()) {
                object[key] = value.clone();
            }
        }
        object["error"] = error;
    }
    Some(Failure(object))
}

pub(super) fn rejection(status: u16, body: &str) -> Failure {
    status_error(status, body, Some("false")).unwrap_or_else(Failure::unknown)
}

fn transcript(result: &Value) -> Result<String, Failure> {
    match result.get("text") {
        Some(Value::String(text)) => Ok(text.trim().to_owned()),
        Some(_) => Ok(String::new()),
        None => Err(Failure::unknown()),
    }
}

fn openai_json_response(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media_type| {
            let media_type = media_type.trim();
            media_type.contains("application/json") || media_type.ends_with("+json")
        })
}

fn retry_delay(headers: &reqwest::header::HeaderMap) -> Duration {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite() && *value >= 0.0)
    };
    if let Some(millis) = header("retry-after-ms") {
        return Duration::from_secs_f64(millis / 1000.0);
    }
    if let Some(seconds) = header("retry-after") {
        return Duration::from_secs_f64(seconds);
    }
    Duration::from_millis(500)
}

async fn transcribe_openai(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    audio: &[u8],
    filetype: &str,
    options: Option<&Value>,
) -> Result<String, Failure> {
    let url = format!("{}/audio/transcriptions", base_url.trim_end_matches('/'));
    let mut remaining = STT_MAX_RETRIES;
    loop {
        let body = multipart::transcription(model, audio, filetype, options);
        let response = client
            .post(&url)
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={}", body.boundary),
            )
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::USER_AGENT, "OpenAI/JS 6.49.0")
            .bearer_auth(api_key)
            .timeout(STT_TIMEOUT)
            .body(body.bytes)
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) if remaining == 0 => return Err(connection(&error)),
            Err(_) => {
                remaining -= 1;
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
        };
        let status = response.status().as_u16();
        let retry_header = response
            .headers()
            .get("x-should-retry")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let headers = response.headers().clone();
        let body = response.text().await;
        if status >= 400 {
            if let Ok(body) = &body
                && let Some(failure) = status_error(status, body, retry_header.as_deref())
            {
                return Err(failure);
            }
            if remaining == 0 {
                return Err(body
                    .ok()
                    .map_or_else(Failure::unknown, |body| rejection(status, &body)));
            }
            remaining -= 1;
            tokio::time::sleep(retry_delay(&headers)).await;
            continue;
        }
        let body = body.map_err(|error| connection(&error))?;
        if !openai_json_response(&headers) {
            return Err(Failure::unknown());
        }
        let result = serde_json::from_str(&body).map_err(|_| Failure::unknown())?;
        return transcript(&result);
    }
}

pub(super) async fn transcribe_deepgram_at(
    client: &reqwest::Client,
    listen_url: &str,
    api_key: &str,
    model: &str,
    audio: &[u8],
) -> Result<String, Failure> {
    let mut url = reqwest::Url::parse(listen_url).map_err(|_| Failure::unknown())?;
    url.query_pairs_mut().append_pair("model", model);
    let response = client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "deepgram/audio+video")
        .header(reqwest::header::AUTHORIZATION, format!("Token {api_key}"))
        .timeout(STT_TIMEOUT)
        .body(audio.to_vec())
        .send()
        .await
        .map_err(|error| connection(&error))?;
    let status = response.status().as_u16();
    let body = response.text().await.map_err(|error| connection(&error))?;
    if !(200..300).contains(&status) {
        let parsed = serde_json::from_str::<Value>(&body).ok();
        let message = parsed
            .as_ref()
            .and_then(|value| {
                ["msg", "message", "error"]
                    .into_iter()
                    .find_map(|key| value.get(key).and_then(Value::as_str))
            })
            .map(str::to_owned)
            .unwrap_or_else(|| parsed.map_or(body.clone(), |value| value.to_string()));
        return Err(Failure(json!({
            "name": "DeepgramApiError",
            "message": message,
            "statusCode": status,
            "__dgError": true
        })));
    }
    let transcript = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            value["results"]["channels"][0]["alternatives"][0]["transcript"]
                .as_str()
                .map(str::to_owned)
        })
        .unwrap_or_default();
    Ok(transcript.trim().to_owned())
}

pub(super) fn openai_base_url() -> String {
    std::env::var("OPENAI_BASE_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| OPENAI_BASE_URL.to_owned())
}

pub(super) async fn transcribe(
    client: &reqwest::Client,
    resolver: Resolver,
    api_key: &str,
    model: &str,
    audio: &[u8],
    filetype: &str,
    options: Option<&Value>,
) -> Result<String, Failure> {
    let base_url = match resolver {
        Resolver::OpenAi => openai_base_url(),
        Resolver::OpenAiCompatible(base_url) => base_url.to_owned(),
        Resolver::Deepgram => {
            return transcribe_deepgram_at(client, DEEPGRAM_LISTEN_URL, api_key, model, audio)
                .await;
        }
        Resolver::Mistral => {
            return transcribe_mistral(client, api_key, model, audio, filetype).await;
        }
    };
    transcribe_openai(client, &base_url, api_key, model, audio, filetype, options).await
}

async fn transcribe_mistral(
    client: &reqwest::Client,
    api_key: &str,
    model: &str,
    audio: &[u8],
    filetype: &str,
) -> Result<String, Failure> {
    let body = multipart::mistral(model, audio, filetype);
    let response = client
        .post(MISTRAL_TRANSCRIPTIONS_URL)
        .header(
            reqwest::header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={}", body.boundary),
        )
        .header(reqwest::header::ACCEPT, "application/json")
        .header(
            reqwest::header::USER_AGENT,
            "mistral-client-typescript/2.7.0",
        )
        .bearer_auth(api_key)
        .timeout(STT_TIMEOUT)
        .body(body.bytes)
        .send()
        .await;
    let response = match response {
        Ok(response) => response,
        Err(error) => return Err(connection(&error)),
    };
    let status = response.status().as_u16();
    let body = response.text().await;
    let body = match body {
        Ok(body) => body,
        Err(error) => return Err(connection(&error)),
    };
    if !(200..300).contains(&status) {
        let parsed = serde_json::from_str::<Value>(&body).ok();
        return Err(Failure(json!({
            "name": "SDKError",
            "message": format!("API error occurred: Status {status}. Body: {body}"),
            "statusCode": status,
            "body": body,
            "error": parsed.as_ref().and_then(|parsed| parsed.get("message"))
        })));
    }
    let text = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            (value["model"].is_string() && value["language"].is_string())
                .then(|| value["text"].as_str().map(str::to_owned))
                .flatten()
        })
        .ok_or_else(Failure::unknown)?;
    Ok(text.trim().to_owned())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Realtime {
    Live { token: String, expires_at: String },
    RejectedKey(&'static str),
    Batch,
}

pub(super) fn realtime_outcome(status: u16, body: &str) -> Realtime {
    if !(200..300).contains(&status) {
        let error = json!({
            "name": "RealtimeSessionError",
            "message": format!("Realtime session request failed ({status})"),
            "statusCode": status,
            "responseBody": body
        });
        return if status == 401 || classify_provider_error(&error) == ProviderFailureKind::Quota {
            Realtime::RejectedKey(Failure(error.clone()).reason())
        } else {
            Realtime::Batch
        };
    }
    let session = serde_json::from_str::<Value>(body).ok().and_then(|value| {
        let secret = value.get("client_secret")?.as_object()?;
        let text = |key: &str| {
            secret
                .get(key)?
                .as_str()
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Some((text("value")?, text("expires_at")?))
    });
    match session {
        Some((token, expires_at)) => Realtime::Live { token, expires_at },
        None => Realtime::Batch,
    }
}

pub(super) enum Mint {
    Live(String, String),
    RejectedKey(&'static str),
    Batch,
}

pub(super) struct ClientSessions {
    pub(super) api_key: String,
    pub(super) model: String,
}

impl ClientSessions {
    pub(super) fn body(&self) -> String {
        json!({"purpose": "realtime", "model": self.model}).to_string()
    }
}

pub(super) async fn mint(client: &reqwest::Client, api_key: &str, model: &str) -> Mint {
    let request = ClientSessions {
        api_key: api_key.to_owned(),
        model: model.to_owned(),
    };
    let response = client
        .post(CLIENT_SESSIONS_URL)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .bearer_auth(&request.api_key)
        .timeout(MINT_TIMEOUT)
        .body(request.body())
        .send()
        .await;
    let response = match response {
        Ok(response) => response,
        Err(_) => return Mint::Batch,
    };
    let status = response.status().as_u16();
    let body = response.text().await;
    let body = body.unwrap_or_default();
    match realtime_outcome(status, &body) {
        Realtime::Live { token, expires_at } => Mint::Live(token, expires_at),
        Realtime::RejectedKey(reason) => Mint::RejectedKey(reason),
        Realtime::Batch => Mint::Batch,
    }
}

pub(super) fn realtime_url(model: &str) -> String {
    format!("{REALTIME_URL}?model={}", encode_uri_component(model))
}

fn encode_uri_component(raw: &str) -> String {
    let mut encoded = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}
