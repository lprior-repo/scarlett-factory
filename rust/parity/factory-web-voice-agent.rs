use super::{
    AUDIO_FILETYPES, Duration, ProjectReads, Scope, api_keys, cors, key_for, native_json, provider,
    rate_key, rate_limited, selection, user_error,
};
use axum::{
    body::Body,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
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
        Action::Listener | Action::Listen(_) => {
            let selected = match selection(storage, headers, None).await {
                Ok(selected) => selected,
                Err(response) if response.status() == StatusCode::BAD_REQUEST => return None,
                Err(response) => return Some(response),
            };
            let Action::Listen(body) = action else {
                return Some(native_json(
                    StatusCode::OK,
                    json!({"enabled":true}),
                    headers,
                ));
            };
            let Some(audio) = decode_audio(body.get("audio")).filter(|a| !a.is_empty()) else {
                return Some(user_error(headers, "Invalid audio data."));
            };
            let options = body.get("options");
            let filetype = match options.and_then(|o| o.get("filetype")) {
                None => "mp3",
                Some(Value::String(t))
                    if AUDIO_FILETYPES.iter().any(|(_, ext)| *ext == t.as_str()) =>
                {
                    t.as_str()
                }
                _ => return Some(user_error(headers, "Unsupported audio file type.")),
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
                options,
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
    let fail = || {
        native_json(
            StatusCode::BAD_GATEWAY,
            json!({"error":"Failed to generate speech"}),
            headers,
        )
    };
    let mut response = match storage
        .provider_check_client
        .post(url)
        .bearer_auth(key)
        .json(&options)
        .timeout(Duration::from_secs(60))
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => response,
        _ => return fail(),
    };
    const LIMIT: usize = 16 * 1024 * 1024;
    let size = response.content_length().unwrap_or(0);
    if size > LIMIT as u64 {
        return fail();
    }
    let mut audio = Vec::with_capacity(size as usize);
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= LIMIT - audio.len() => {
                audio.extend_from_slice(&chunk)
            }
            Ok(None) => break,
            _ => return fail(),
        }
    }
    if audio.is_empty() {
        return fail();
    }
    let mut reply = Response::new(Body::from(audio));
    reply.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(content_type),
    );
    cors(reply, headers)
}
