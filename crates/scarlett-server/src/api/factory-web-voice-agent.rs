use super::{
    AUDIO_FILETYPES, Duration, ProjectReads, Scope, api_keys, cors, key_for, native_json, provider,
    rate_key, rate_limited, selection, user_error,
};
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use futures_util::StreamExt;
use rig_reqwest::reqwest;
use serde_json::{Map, Value, json};

pub(in crate::units) enum Action {
    Speakers,
    Listener,
    Speak(Map<String, Value>),
    Listen(Map<String, Value>),
}

pub(in crate::units) async fn execute(
    storage: &ProjectReads,
    headers: &HeaderMap,
    action: Action,
) -> Option<Response> {
    match action {
        Action::Speakers | Action::Speak(_) => {
            let scope = Scope::user();
            let keys =
                match api_keys(&storage.pool, &storage.sandbox_env_key, &scope, headers).await {
                    Ok(keys) => keys,
                    Err(response) => return Some(response),
                };
            let key = key_for(&keys, "openai")?;
            if let Action::Speak(body) = action {
                if let Some(response) = rate_limited(&rate_key(&scope), true) {
                    return Some(cors(response, headers));
                }
                return Some(speak(storage, key, body, headers).await);
            }
            let speakers = [
                "alloy", "echo", "fable", "onyx", "nova", "shimmer", "ash", "coral", "sage",
            ]
            .map(|id| json!({"voiceId":id}));
            Some(native_json(
                StatusCode::OK,
                Value::Array(speakers.into()),
                headers,
            ))
        }
        Action::Listener => match selection(storage, headers, None).await {
            Ok(_) => Some(native_json(
                StatusCode::OK,
                json!({"enabled":true}),
                headers,
            )),
            Err(response) if response.status() == StatusCode::BAD_REQUEST => None,
            Err(response) => Some(response),
        },
        Action::Listen(body) => {
            let (audio, filetype) = match validated_audio(&body, headers) {
                Ok(audio) => audio,
                Err(response) => return Some(response),
            };
            let selected = match selection(storage, headers, None).await {
                Ok(selected) => selected,
                Err(response) if response.status() == StatusCode::BAD_REQUEST => return None,
                Err(response) => return Some(response),
            };
            if let Some(response) = rate_limited(&selected.rate_key, true) {
                return Some(cors(response, headers));
            }
            let result = provider::transcribe(
                &storage.provider_check_client,
                selected.entry.resolver,
                &selected.api_key,
                selected.entry.model,
                &audio,
                filetype,
                body.get("options"),
            )
            .await;
            Some(match result {
                Ok(text) => native_json(StatusCode::OK, json!({"text":text}), headers),
                Err(failure) => native_json(
                    StatusCode::BAD_GATEWAY,
                    json!({"error":format!("Transcription failed: {}.",failure.reason())}),
                    headers,
                ),
            })
        }
    }
}

fn validated_audio<'a>(
    body: &'a Map<String, Value>,
    headers: &HeaderMap,
) -> Result<(Vec<u8>, &'a str), Response> {
    let Some(audio) = decode_audio(body.get("audio")).filter(|audio| !audio.is_empty()) else {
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
        .or_else(|| body.remove("speakerId"))
        .unwrap_or_else(|| json!("alloy"));
    let format = options
        .remove("responseFormat")
        .unwrap_or_else(|| json!("mp3"));
    let content_type = match format.as_str() {
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("opus") => "audio/ogg",
        Some("aac") => "audio/aac",
        Some("flac") => "audio/flac",
        Some("pcm") => "audio/pcm",
        _ => return user_error(headers, "Unsupported speech format."),
    };
    let text = body.remove("text").unwrap_or_default();
    options.insert("input".into(), text);
    options.insert("voice".into(), speaker);
    options.insert("model".into(), json!("tts-1"));
    options.insert("response_format".into(), format);
    let url = format!(
        "{}/audio/speech",
        provider::openai_base_url().trim_end_matches('/')
    );
    let response = storage
        .provider_check_client
        .post(url)
        .bearer_auth(key)
        .json(&options)
        .timeout(Duration::from_secs(60))
        .send()
        .await;
    relay_speech(response, content_type, headers).await
}

async fn relay_speech(
    response: Result<reqwest::Response, reqwest::Error>,
    content_type: &'static str,
    headers: &HeaderMap,
) -> Response {
    const LIMIT: usize = 16 * 1024 * 1024;
    let fail = || {
        native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Failed to generate speech"}),
            headers,
        )
    };
    let mut response = match response {
        Ok(response)
            if response.status().is_success()
                && response
                    .content_length()
                    .is_none_or(|size| size <= LIMIT as u64) =>
        {
            response
        }
        _ => return fail(),
    };
    let first = match response.chunk().await {
        Ok(Some(chunk)) if !chunk.is_empty() && chunk.len() <= LIMIT => chunk,
        _ => return fail(),
    };
    let remaining = LIMIT - first.len();
    let rest = futures_util::stream::try_unfold(
        (response, remaining),
        |(mut response, remaining)| async move {
            let Some(chunk) = response.chunk().await.map_err(std::io::Error::other)? else {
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
    reply.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(content_type),
    );
    cors(reply, headers)
}

#[cfg(test)]
mod streaming_tests {
    use super::*;
    use axum::{Router, body::Bytes, routing::get};
    use std::{error::Error, io};
    use tokio::time::timeout;

    #[tokio::test]
    async fn speech_releases_first_frame_before_eof_and_rejects_empty_audio()
    -> Result<(), Box<dyn Error>> {
        let app = Router::new()
            .route(
                "/speech",
                get(|| async {
                    let first = futures_util::stream::once(async {
                        Ok::<_, io::Error>(Bytes::from_static(b"RIFF"))
                    });
                    Body::from_stream(first.chain(futures_util::stream::pending()))
                }),
            )
            .route("/empty", get(|| async { Body::empty() }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn(async move { axum::serve(listener, app).await });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?;
        let request = |path| client.get(format!("http://{addr}/{path}")).send();
        let headers = HeaderMap::new();
        let reply = timeout(
            Duration::from_secs(2),
            relay_speech(request("speech").await, "audio/wav", &headers),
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
            let reply = relay_speech(request(path).await, "audio/mpeg", &headers).await;
            assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
        }
        Ok(())
    }
}
