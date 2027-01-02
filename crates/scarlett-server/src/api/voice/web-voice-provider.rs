#![forbid(unsafe_code)]

use std::time::Duration;

use axum::body::Bytes;
use rig_core::{
    providers::openai::{
        OpenAIConfig,
        transcription::TranscriptionResponse,
        wire::{MISTRAL, Transcriptions},
    },
    transcription::TranscriptionRequest,
    wire::{Body, Encoded, Mode, Wire},
};
use rig_reqwest::{
    multipart_form,
    reqwest::{self, header},
};
use scarlett_core::contracts::provider_error::{ProviderFailureKind, classify_provider_error};
use scarlett_runtime::{
    turn::rig_http::once::{OnceError, read_bounded_receipt},
    uri::encode_uri_component,
};
use serde_json::{Value, json};

#[cfg(test)]
#[path = "web-voice-provider-loopback.rs"]
mod loopback;

const VOICE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(10);
const OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
const DEEPGRAM_LISTEN_URL: &str = "https://api.deepgram.com/v1/listen";
const CLIENT_SESSIONS_URL: &str = "https://api.mistral.ai/v1/client/sessions";
const REALTIME_URL: &str = "wss://api.mistral.ai/v1/audio/transcriptions/realtime";
const MINT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Resolver {
    OpenAi,
    OpenAiCompatible(&'static str),
    Deepgram,
    Mistral,
}

#[derive(Debug)]
pub(super) struct Failure(ProviderFailureKind);

impl Failure {
    pub(super) fn unknown() -> Self {
        Self(ProviderFailureKind::Unknown)
    }

    fn connection(error: &reqwest::Error) -> Self {
        if error.is_timeout() {
            Self(ProviderFailureKind::Timeout)
        } else {
            Self::unknown()
        }
    }

    pub(super) fn reason(&self) -> &'static str {
        match self.0 {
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

fn failure_kind(status: u16, body: &[u8]) -> ProviderFailureKind {
    let mut document = match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(fields)) => fields,
        Ok(Value::String(message)) => serde_json::Map::from_iter([("message".into(), message.into())]),
        _ => serde_json::Map::from_iter([(
            "responseBody".into(), String::from_utf8_lossy(body).into_owned().into(),
        )]),
    };
    if !document.contains_key("message")
        && let Some(message) = document.remove("msg")
    {
        document.insert("message".into(), message);
    }
    document.insert("statusCode".into(), status.into());
    classify_provider_error(&Value::Object(document))
}

pub(super) async fn send_encoded(
    client: &reqwest::Client,
    request: axum::http::Request<Body>,
) -> Result<reqwest::Response, Failure> {
    let (head, body) = request.into_parts();
    let request = client
        .request(head.method, head.uri.to_string())
        .headers(head.headers)
        .timeout(VOICE_TIMEOUT);
    let request = match body {
        Body::Bytes(bytes) => request.body(bytes),
        Body::Multipart(form) => {
            request.multipart(multipart_form(form).map_err(|_| Failure::unknown())?)
        }
    };
    request
        .send()
        .await
        .map_err(|error| Failure::connection(&error))
}

async fn read_receipt(response: reqwest::Response) -> Result<Bytes, Failure> {
    read_bounded_receipt(response, VOICE_TIMEOUT)
        .await
        .map_err(|error| match error {
            OnceError::Timeout(_) => Failure(ProviderFailureKind::Timeout),
            _ => Failure::unknown(),
        })
}

fn retry_delay(status: u16, headers: &header::HeaderMap) -> Option<Duration> {
    match headers.get("x-should-retry").and_then(|value| value.to_str().ok()) {
        Some("false") => return None,
        Some("true") => {}
        _ if matches!(status, 408 | 409 | 429 | 500..) => {}
        _ => return None,
    }
    let delay = |name: &str, units: f64| {
        let seconds = headers.get(name)?.to_str().ok()?.parse::<f64>().ok()? / units;
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        Some(Duration::from_secs_f64(seconds.min(MAX_RETRY_DELAY.as_secs_f64())))
    };
    Some(delay("retry-after-ms", 1000.0).or_else(|| delay("retry-after", 1.0))
        .unwrap_or(Duration::from_millis(500)))
}

fn transcription_request(
    audio: Bytes,
    filetype: &str,
    options: Option<&Value>,
    mistral: bool,
) -> TranscriptionRequest {
    let content_type = match (mistral, filetype) {
        (true, "mp4") => "video/mp4",
        (true, "mp3") => "audio/mpeg",
        (true, "wav") => "audio/wav",
        _ => "application/octet-stream",
    };
    let mut request = TranscriptionRequest::new(audio.into())
        .filename(Some(format!("audio.{filetype}")))
        .content_type(content_type);
    if let Some(options) = options.filter(|_| !mistral) {
        let params: serde_json::Map<_, _> = ["language", "prompt", "temperature"].into_iter()
            .filter_map(|name| {
                let value = options.get(name)?;
                (value.is_string() || value.is_number()).then(|| (name.to_owned(), value.clone()))
            })
            .collect();
        if !params.is_empty() {
            request = request.additional_params(Value::Object(params));
        }
    }
    request
}

async fn send_transcription(
    client: &reqwest::Client,
    mut encoded: Encoded,
    retry: bool,
) -> Result<reqwest::Response, Failure> {
    encoded.request.headers_mut().insert(
        header::ACCEPT,
        header::HeaderValue::from_static("application/json"),
    );
    let retry_request = match encoded.request.body() {
        Body::Multipart(form) if retry => {
            let mut request = axum::http::Request::new(Body::Multipart(form.clone()));
            *request.method_mut() = encoded.request.method().clone();
            *request.uri_mut() = encoded.request.uri().clone();
            *request.headers_mut() = encoded.request.headers().clone();
            Some(request)
        }
        _ => None,
    };
    let response = send_encoded(client, encoded.request).await;
    let Some(request) = retry_request else {
        return response;
    };
    let delay = match &response {
        Err(_) => Some(Duration::from_millis(500)),
        Ok(response) if !response.status().is_success() => {
            retry_delay(response.status().as_u16(), response.headers())
        }
        Ok(_) => None,
    };
    let Some(delay) = delay else {
        return response;
    };
    drop(response);
    tokio::time::sleep(delay).await;
    send_encoded(client, request).await
}

async fn transcribe_multipart(
    client: &reqwest::Client,
    config: OpenAIConfig,
    model: &str,
    request: TranscriptionRequest,
    mistral: bool,
) -> Result<String, Failure> {
    let encoded = Transcriptions::new(config, model)
        .encode(request, Mode::Unary)
        .map_err(|_| Failure::unknown())?;
    let response = send_transcription(client, encoded, !mistral).await?;
    let status = response.status();
    let is_json = json_content_type(response.headers());
    if !status.is_success() {
        let body = read_receipt(response).await.unwrap_or_default();
        return Err(Failure(failure_kind(status.as_u16(), &body)));
    }
    let body = read_receipt(response).await?;
    if !mistral && !is_json {
        return Err(Failure::unknown());
    }
    transcript_text(&body, mistral)
}

fn transcript_text(body: &[u8], mistral: bool) -> Result<String, Failure> {
    if let Ok(response) = serde_json::from_slice::<TranscriptionResponse>(body) {
        if mistral {
            #[derive(serde::Deserialize)]
            struct MistralMetadata {
                #[serde(rename = "model")]
                _model: String,
            }
            if response.language.is_none()
                || serde_json::from_slice::<MistralMetadata>(body).is_err()
            {
                return Err(Failure::unknown());
            }
        }
        return Ok(response.text.trim().to_owned());
    }
    if !mistral
        && let Ok(value) = serde_json::from_slice::<Value>(body)
        && value.get("text").is_some_and(|text| !text.is_string())
    {
        return Ok(String::new());
    }
    Err(Failure::unknown())
}

fn json_content_type(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|media_type| {
            let media_type = media_type.trim();
            media_type.contains("application/json") || media_type.ends_with("+json")
        })
}

async fn transcribe_deepgram_at(
    client: &reqwest::Client,
    listen_url: &str,
    api_key: &str,
    model: &str,
    audio: Bytes,
) -> Result<String, Failure> {
    let mut url = reqwest::Url::parse(listen_url).map_err(|_| Failure::unknown())?;
    let mut authorization = header::HeaderValue::from_str(&format!("Token {api_key}"))
        .map_err(|_| Failure::unknown())?;
    authorization.set_sensitive(true);
    url.query_pairs_mut().append_pair("model", model);
    let response = client
        .post(url)
        .header(header::CONTENT_TYPE, "deepgram/audio+video")
        .header(header::AUTHORIZATION, authorization)
        .timeout(VOICE_TIMEOUT)
        .body(audio)
        .send()
        .await
        .map_err(|error| Failure::connection(&error))?;
    let status = response.status();
    let body = read_receipt(response).await?;
    if !status.is_success() {
        return Err(Failure(failure_kind(status.as_u16(), &body)));
    }
    let result = serde_json::from_slice::<Value>(&body).unwrap_or_default();
    Ok(result["results"]["channels"][0]["alternatives"][0]["transcript"]
        .as_str().unwrap_or_default().trim().to_owned())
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
    audio: Bytes,
    filetype: &str,
    options: Option<&Value>,
) -> Result<String, Failure> {
    let config = match resolver {
        Resolver::OpenAi => OpenAIConfig::new(api_key).with_base_url(openai_base_url()),
        Resolver::OpenAiCompatible(base_url) => OpenAIConfig::new(api_key).with_base_url(base_url),
        Resolver::Mistral => OpenAIConfig::with_key(&MISTRAL, api_key),
        Resolver::Deepgram => {
            return transcribe_deepgram_at(client, DEEPGRAM_LISTEN_URL, api_key, model, audio)
                .await;
        }
    };
    let mistral = resolver == Resolver::Mistral;
    let request = transcription_request(audio, filetype, options, mistral);
    transcribe_multipart(client, config, model, request, mistral).await
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Mint {
    Live { token: String, expires_at: String },
    RejectedKey(&'static str),
    Batch,
}

fn realtime_outcome(status: u16, body: &[u8]) -> Mint {
    if !(200..300).contains(&status) {
        let failure = Failure(failure_kind(status, body));
        return if status == 401 || failure.0 == ProviderFailureKind::Quota {
            Mint::RejectedKey(failure.reason())
        } else {
            Mint::Batch
        };
    }
    let session = serde_json::from_slice::<Value>(body).ok().and_then(|value| {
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
        Some((token, expires_at)) => Mint::Live { token, expires_at },
        None => Mint::Batch,
    }
}

pub(super) async fn mint(client: &reqwest::Client, api_key: &str, model: &str) -> Mint {
    let response = client
        .post(CLIENT_SESSIONS_URL)
        .bearer_auth(api_key)
        .timeout(MINT_TIMEOUT)
        .json(&json!({"purpose": "realtime", "model": model}))
        .send()
        .await;
    let Ok(response) = response else {
        return Mint::Batch;
    };
    let status = response.status().as_u16();
    let body = read_bounded_receipt(response, MINT_TIMEOUT).await.unwrap_or_default();
    realtime_outcome(status, &body)
}

pub(super) fn realtime_url(model: &str) -> String {
    format!("{REALTIME_URL}?model={}", encode_uri_component(model))
}
