use super::agentvoiceparity::{PROJECT, add_factory_key, voice, voice_raw};
use super::*;
use axum::{
    extract::State,
    response::{IntoResponse, Response},
    routing::post,
};
use std::sync::{Arc, Mutex};
const SPEECH: &[u8] = b"ID3\x00\xffexample";
const AUDIO: &[u8] = b"\x00\x01mounted audio bytes\xff";
#[derive(Clone, Debug)]
struct Captured {
    path: String,
    authorization: Option<String>,
    content_type: Option<String>,
    body: Vec<u8>,
}
#[derive(Clone)]
struct FixtureState(Arc<Mutex<Vec<Captured>>>);

async fn response(State(state): State<FixtureState>, request: axum::extract::Request) -> Response {
    let path = request.uri().path().to_owned();
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let body = match to_bytes(request.into_body(), 1_048_576).await {
        Ok(body) => body.to_vec(),
        Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
    };
    let Ok(mut captured) = state.0.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    captured.push(Captured {
        path: path.clone(),
        authorization,
        content_type,
        body,
    });
    match path.as_str() {
        "/v1/audio/speech" => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "audio/mpeg")
            .body(Body::from(SPEECH))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        "/v1/audio/transcriptions" => {
            axum::Json(json!({"text":"fixture transcript"})).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn server() -> TestResult<(
    String,
    Arc<Mutex<Vec<Captured>>>,
    tokio::task::JoinHandle<()>,
)> {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/audio/speech", post(response))
        .route("/v1/audio/transcriptions", post(response))
        .with_state(FixtureState(Arc::clone(&captured)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{address}/v1"), captured, task))
}
#[tokio::test]
async fn configured_agent_and_web_audio_use_scoped_credentials_and_the_selected_model() -> TestResult
{
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let (base, seen, server) = server().await?;
        run_with_provider(&base, "not-the-stored-credential").await?;
        server.abort();
        let requests = seen.lock().map_err(|e| e.to_string())?;
        assert_eq!(requests.len(), 5);
        for (index, request) in requests.iter().enumerate() {
            let credential = if index < 4 {
                "Bearer synthetic-factory-openai"
            } else {
                "Bearer synthetic-local-openai"
            };
            assert_eq!(request.authorization.as_deref(), Some(credential));
        }
        for (n, expected) in ["nova", "onyx"].iter().enumerate() {
            let r = &requests[n * 2];
            assert_eq!(r.path, "/v1/audio/speech");
            let payload: Value = serde_json::from_slice(&r.body)?;
            assert_eq!(payload["input"], "Hello sound");
            assert_eq!(payload["model"], "tts-1");
            assert_eq!(payload["voice"], *expected);
            assert_eq!(payload["speed"], 1.2);
            let r = &requests[n * 2 + 1];
            assert_eq!(r.path, "/v1/audio/transcriptions");
            assert!(
                r.content_type
                    .as_deref()
                    .is_some_and(|v| v.starts_with("multipart/form-data; boundary="))
            );
            let wire = String::from_utf8_lossy(&r.body);
            assert!(
                wire.contains("gpt-4o-mini-transcribe")
                    && wire.contains("audio.wav")
                    && wire.contains("name=\"language\"\r\n\r\nen")
            );
            assert!(r.body.windows(AUDIO.len()).any(|chunk| chunk == AUDIO));
        }
        assert_eq!(requests[4].path, "/v1/audio/transcriptions");
        assert!(
            requests[4]
                .content_type
                .as_deref()
                .is_some_and(|value| value.starts_with("multipart/form-data; boundary=")),
            "direct upload should be multipart"
        );
        let wire = String::from_utf8_lossy(&requests[4].body);
        assert!(
            wire.contains("gpt-4o-mini-transcribe") && wire.contains("audio.wav"),
            "direct upload must retain the selected model and filename: {wire}"
        );
        assert!(
            requests[4]
                .body
                .windows(AUDIO.len())
                .any(|chunk| chunk == AUDIO)
        );
        return Ok(());
    }
    let fx = fixture().await?;
    crate::units::web_voice::ensure_schema(&fx.pool).await?;
    sqlx::raw_sql(VOICE_FIXTURES).execute(&fx.pool).await?;
    add_factory_key(&fx).await?;
    let router = router_for(&fx).await?;
    let (status, settings) = send(
        &router,
        Method::PUT,
        "/web/voice/settings",
        Some(json!({"provider":"openai","model":"gpt-4o-mini-transcribe"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{settings}");
    let (status, listener) = voice(
        &router,
        Some(PROJECT),
        Method::GET,
        "/api/agents/code-agent/voice/listener",
        None,
    )
    .await?;
    assert_eq!(
        (status, listener),
        (StatusCode::OK, json!({"enabled":true}))
    );
    use base64::Engine as _;
    let (status, voices) = voice(
        &router,
        Some(PROJECT),
        Method::GET,
        "/api/agents/code-agent/voice/speakers",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{voices}");
    assert!(
        voices
            .as_array()
            .is_some_and(|a| a.iter().any(|s| s["voiceId"] == "nova"))
    );
    for (options, audio) in [
        (
            json!({"speaker":"nova","speed":1.2}),
            json!(base64::engine::general_purpose::STANDARD.encode(AUDIO)),
        ),
        (json!({"speed":1.2}), json!({"type":"Buffer","data":AUDIO})),
    ] {
        let (status, h, bytes) = voice_raw(
            &router,
            Some(PROJECT),
            Method::POST,
            "/api/agents/code-agent/voice/speak",
            Some(json!({"text":"Hello sound","speakerId":"onyx","options":options})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{bytes:?}");
        assert_eq!(h[header::CONTENT_TYPE], "audio/mpeg");
        assert_eq!(bytes.as_ref(), SPEECH);
        let (status, result) = voice(
            &router,
            Some(PROJECT),
            Method::POST,
            "/api/agents/code-agent/voice/listen",
            Some(json!({"audio":audio,"options":{"filetype":"wav","language":"en"}})),
        )
        .await?;
        assert_eq!(
            (status, result),
            (StatusCode::OK, json!({"text":"fixture transcript"}))
        );
    }
    for bad in [
        json!({"audio":"!invalid"}),
        json!({"audio":[1,2,3],"options":{"filetype":"../evil"}}),
    ] {
        assert_eq!(
            voice(
                &router,
                Some(PROJECT),
                Method::POST,
                "/api/agents/code-agent/voice/listen",
                Some(bad)
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    let upload = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/web/voice/transcribe")
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "audio/wav")
        .body(Body::from(AUDIO))?;
    let response = router.oneshot(upload).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let result: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await?)?;
    assert_eq!(
        result,
        json!({"text":"fixture transcript","provider":"openai","model":"gpt-4o-mini-transcribe"})
    );
    Ok(())
}
