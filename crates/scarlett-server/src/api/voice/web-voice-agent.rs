use super::{
    AUDIO_FILETYPES, PersistentReserveError, ProjectReads, Scope, api_keys, cors, key_for,
    native_json, provider, rate_limited_response, reserve_persistent_rate_limit, selection_in,
    unavailable, user_error,
};
use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use futures_util::StreamExt;
use rig_core::{
    audio_generation::{AudioEncoding, AudioGenerationRequest},
    providers::openai::{OpenAIConfig, audio_generation::TTS_1, wire::Speech},
    wire::{Mode, Wire},
};
use rig_reqwest::reqwest;
use serde_json::{Map, Value, json};

const NO_PROVIDER: &str = "No voice provider configured";
const SPEECH_FAILED: &str = "Failed to generate speech";
const MAX_SPEECH_BYTES: usize = 16 * 1024 * 1024;

pub(in crate::units) struct Recording {
    pub(in crate::units) fields: Map<String, Value>,
    pub(in crate::units) file: Option<Bytes>,
}

pub(in crate::units) enum Action {
    Speakers,
    Listener,
    Speak(Map<String, Value>),
    Listen(Recording),
}

fn failed(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error": message}), headers)
}

pub(in crate::units) async fn execute(
    storage: &ProjectReads,
    scope: &Scope,
    headers: &HeaderMap,
    action: Action,
) -> Response {
    match action {
        Action::Speakers | Action::Speak(_) => {
            let keys = match api_keys(&storage.pool, &storage.sandbox_env_key, scope, headers).await
            {
                Ok(keys) => keys,
                Err(response) => return response,
            };
            let key = key_for(&keys, "openai");
            match (action, key) {
                (Action::Speak(_), None) => failed(StatusCode::BAD_REQUEST, NO_PROVIDER, headers),
                (Action::Speak(body), Some(key)) => {
                    let mut reservation =
                        match reserve_persistent_rate_limit(&storage.pool, scope).await {
                            Ok(reservation) => reservation,
                            Err(PersistentReserveError::Limited(retry_after)) => {
                                return cors(rate_limited_response(retry_after), headers);
                            }
                            Err(PersistentReserveError::Storage) => return unavailable(headers),
                        };
                    let response = speak(storage, key, body, headers).await;
                    if response.status().is_success() && reservation.commit().await.is_err() {
                        return unavailable(headers);
                    }
                    response
                }
                (_, None) => native_json(StatusCode::OK, json!([]), headers),
                (_, Some(_)) => {
                    let speakers = [
                        "alloy", "echo", "fable", "onyx", "nova", "shimmer", "ash", "coral", "sage",
                    ]
                    .map(|id| json!({"voiceId":id}));
                    native_json(StatusCode::OK, Value::Array(speakers.into()), headers)
                }
            }
        }
        Action::Listener => {
            let enabled = match selection_in(storage, headers, scope.clone()).await {
                Ok(_) => true,
                Err(response) if response.status() == StatusCode::BAD_REQUEST => false,
                Err(response) => return response,
            };
            native_json(StatusCode::OK, json!({"enabled":enabled}), headers)
        }
        Action::Listen(recording) => listen(storage, scope, recording, headers).await,
    }
}

async fn listen(
    storage: &ProjectReads,
    scope: &Scope,
    recording: Recording,
    headers: &HeaderMap,
) -> Response {
    let Recording { fields, file } = recording;
    let (audio, filetype) = match validated_audio(&fields, file, headers) {
        Ok(audio) => audio,
        Err(response) => return response,
    };
    let selected = match selection_in(storage, headers, scope.clone()).await {
        Ok(selected) => selected,
        Err(response) if response.status() == StatusCode::BAD_REQUEST => {
            return failed(StatusCode::INTERNAL_SERVER_ERROR, NO_PROVIDER, headers);
        }
        Err(response) => return response,
    };
    let mut reservation = match reserve_persistent_rate_limit(&storage.pool, &selected.scope).await
    {
        Ok(reservation) => reservation,
        Err(PersistentReserveError::Limited(retry_after)) => {
            return cors(rate_limited_response(retry_after), headers);
        }
        Err(PersistentReserveError::Storage) => return unavailable(headers),
    };
    let result = provider::transcribe(
        &storage.provider_check_client,
        selected.entry.resolver,
        &selected.api_key,
        selected.entry.model,
        audio,
        filetype,
        fields.get("options"),
    )
    .await;
    match result {
        Ok(text) => {
            if reservation.commit().await.is_err() {
                return unavailable(headers);
            }
            native_json(StatusCode::OK, json!({"text":text}), headers)
        }
        Err(failure) => failed(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Transcription failed: {}.", failure.reason()),
            headers,
        ),
    }
}

fn validated_audio<'a>(
    body: &'a Map<String, Value>,
    file: Option<Bytes>,
    headers: &HeaderMap,
) -> Result<(Bytes, &'a str), Response> {
    let Some(audio) = file
        .or_else(|| decode_audio(body.get("audio")).map(Bytes::from))
        .filter(|audio| !audio.is_empty())
    else {
        return Err(user_error(headers, "Invalid audio data."));
    };
    let filetype = match body
        .get("options")
        .and_then(|options| options.get("filetype"))
    {
        None => "mp3",
        Some(Value::String(filetype))
            if AUDIO_FILETYPES
                .iter()
                .any(|(_, extension)| *extension == filetype.as_str()) =>
        {
            filetype.as_str()
        }
        _ => return Err(user_error(headers, "Unsupported audio file type.")),
    };
    Ok((audio, filetype))
}

fn decode_audio(audio: Option<&Value>) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let audio = audio?;
    if let Some(text) = audio.as_str() {
        return base64::engine::general_purpose::STANDARD.decode(text).ok();
    }
    let values = audio.as_array().or_else(|| {
        (audio.get("type").and_then(Value::as_str) == Some("Buffer"))
            .then(|| audio.get("data").and_then(Value::as_array))
            .flatten()
    })?;

    values
        .iter()
        .map(|value| u8::try_from(value.as_u64()?).ok())
        .collect()
}

async fn speak(
    storage: &ProjectReads,
    key: &str,
    mut body: Map<String, Value>,
    headers: &HeaderMap,
) -> Response {
    let mut options = match body.remove("options") {
        Some(Value::Object(options)) => options,
        _ => Map::new(),
    };
    let speaker = options
        .remove("speaker")
        .or_else(|| body.remove("speakerId"));
    let format = match options.remove("responseFormat").as_ref() {
        None => AudioEncoding::Mp3,
        Some(value) => match value.as_str() {
            Some("mp3") => AudioEncoding::Mp3,
            Some("wav") => AudioEncoding::Wav,
            Some("opus") => AudioEncoding::Opus,
            Some("aac") => AudioEncoding::Aac,
            Some("flac") => AudioEncoding::Flac,
            Some("pcm") => AudioEncoding::Pcm,
            _ => return user_error(headers, "Unsupported speech format."),
        },
    };
    for key in ["model", "input", "voice", "response_format"] {
        options.remove(key);
    }
    let text = match body.remove("text") {
        Some(Value::String(text)) => text,
        _ => return failed(StatusCode::INTERNAL_SERVER_ERROR, SPEECH_FAILED, headers),
    };
    let voice = match speaker {
        Some(Value::String(voice)) => voice,
        _ => "alloy".into(),
    };
    let request = AudioGenerationRequest::new(text, voice)
    .format(format)
    .additional_params(Value::Object(options));
    let response = request_speech(
        &storage.provider_check_client,
        &provider::openai_base_url(),
        key,
        request,
    ).await;
    relay_speech(response, headers).await
}
async fn request_speech(
    client: &reqwest::Client,
    base_url: &str,
    key: &str,
    request: AudioGenerationRequest,
) -> Result<reqwest::Response, provider::Failure> {
    let config = OpenAIConfig::new(key).with_base_url(base_url);
    let encoded = Speech::new(config, TTS_1)
        .encode(request, Mode::Streaming)
        .map_err(|_| provider::Failure::unknown())?;
    provider::send_encoded(client, encoded.request).await
}

async fn relay_speech(
    response: Result<reqwest::Response, provider::Failure>,
    headers: &HeaderMap,
) -> Response {
    let fail = || failed(StatusCode::INTERNAL_SERVER_ERROR, SPEECH_FAILED, headers);
    let mut response = match response {
        Ok(response) => response,
        Err(_) => return fail(),
    };
    if !response.status().is_success() {
        return fail();
    }
    let Some(content_type) = response
        .headers()
        .get(header::CONTENT_TYPE)
        .filter(|value| {
            value.to_str().ok().is_some_and(|value| {
                value
                    .trim_start()
                    .to_ascii_lowercase()
                    .starts_with("audio/")
            })
        })
        .cloned()
    else {
        return fail();
    };
    if response
        .content_length()
        .is_some_and(|size| size > MAX_SPEECH_BYTES as u64)
    {
        return fail();
    }
    let first = match response.chunk().await {
        Ok(Some(chunk)) if !chunk.is_empty() && chunk.len() <= MAX_SPEECH_BYTES => chunk,
        Err(_) => return fail(),
        _ => return fail(),
    };
    let remaining = MAX_SPEECH_BYTES - first.len();
    let rest = futures_util::stream::try_unfold(
        (response, remaining),
        |(mut response, remaining)| async move {
            let Some(chunk) = response.chunk().await.map_err(|_| {
                std::io::Error::other("Speech response ended before the provider finished")
            })? else {
                return Ok(None);
            };
            let remaining = remaining
                .checked_sub(chunk.len())
                .ok_or_else(|| std::io::Error::other("Speech response exceeded size limit"))?;
            Ok::<_, std::io::Error>(Some((chunk, (response, remaining))))
        },
    );
    let audio = futures_util::stream::once(async move { Ok(first) }).chain(rest);
    let mut reply = Response::new(Body::from_stream(audio));
    reply
        .headers_mut()
        .insert(header::CONTENT_TYPE, content_type);
    cors(reply, headers)
}

#[cfg(test)]
mod streaming_tests {
    use super::*;
    use axum::{Router, routing::post};
    use std::{error::Error, io, time::Duration};
    use tokio::time::timeout;

    #[tokio::test]
    async fn speech_releases_first_frame_before_eof_and_rejects_empty_audio()
    -> Result<(), Box<dyn Error>> {
        let app = Router::new()
            .route(
                "/speech/audio/speech",
                post(|| async {
                    let first = futures_util::stream::once(async {
                        Ok::<_, io::Error>(Bytes::from_static(b"RIFF"))
                    });
                    (
                        [(header::CONTENT_TYPE, "audio/wav")],
                        Body::from_stream(first.chain(futures_util::stream::pending())),
                    )
                }),
            )
            .route(
                "/empty/audio/speech",
                post(|| async { ([(header::CONTENT_TYPE, "audio/mpeg")], Body::empty()) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?;
        let request = |path| {
            let client = &client;
            async move {
                request_speech(client, &format!("http://{addr}/{path}"), "fixture-key",
                    AudioGenerationRequest::new("test", "alloy")).await
            }
        };
        let headers = HeaderMap::new();
        let reply = timeout(
            Duration::from_secs(2),
            relay_speech(request("speech").await, &headers),
        )
        .await?;
        assert_eq!(reply.status(), StatusCode::OK);
        assert_eq!(reply.headers()[header::CONTENT_TYPE], "audio/wav");
        let mut stream = reply.into_body().into_data_stream();
        let first = timeout(Duration::from_secs(2), stream.next())
            .await?
            .ok_or("missing first frame")??;
        assert_eq!(first.as_ref(), b"RIFF");
        for path in ["empty", "missing"] {
            let reply = relay_speech(request(path).await, &headers).await;
            assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
        }
        Ok(())
    }
}
