use super::*;
use axum::{
    extract::State,
    response::{IntoResponse, Response},
    routing::get,
};
use base64::Engine as _;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const FIXTURES: &str = include_str!("../../http/mounted-contracts/voice-fixtures.sql");
const FACTORY_PROJECT: &str = "00000000-0000-4000-8000-000000000061";
pub(super) const PROJECT: &str = "00000000-0000-4000-8000-000000000062";
const NON_FACTORY_PROJECT: &str = "00000000-0000-4000-8000-000000000064";
const FOREIGN_PROJECT: &str = "00000000-0000-4000-8000-000000000063";
const AUDIO: &[u8] = b"\x00\x01recorded audio\xff";
const SPEECH: &[u8] = b"ID3\x00\xffrecorded speech";
const SPEAKERS: &str = "/api/agents/code-agent/voice/speakers";
const LISTENER: &str = "/api/agents/code-agent/voice/listener";
const SPEAK: &str = "/api/agents/code-agent/voice/speak";
const LISTEN: &str = "/api/agents/code-agent/voice/listen";

fn request(method: Method, path: &str, project: Option<&str>) -> axum::http::request::Builder {
    let builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost");
    match project {
        Some(project) => builder.header("x-scarlett-project", project),
        None => builder,
    }
}

async fn finish(
    router: &Router,
    request: Request<Body>,
) -> TestResult<(StatusCode, HeaderMap, Bytes)> {
    let (parts, body) = timeout(Duration::from_secs(30), router.clone().oneshot(request))
        .await??
        .into_parts();
    let bytes = timeout(Duration::from_secs(30), to_bytes(body, 32 * 1024 * 1024)).await??;
    Ok((parts.status, parts.headers, bytes))
}

pub(super) async fn voice_raw(
    router: &Router,
    project: Option<&str>,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, HeaderMap, Bytes)> {
    let builder = request(method, path, project);
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?,
        None => builder.body(Body::empty())?,
    };
    finish(router, request).await
}

pub(super) async fn voice(
    router: &Router,
    project: Option<&str>,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let (status, _, bytes) = voice_raw(router, project, method, path, body).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

pub(super) async fn seed_project(fx: &Fixture) -> TestResult {
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,model_scope,created_at,updated_at) VALUES ($1::uuid,'local','local','voice project','factory',now(),now())")
        .bind(PROJECT)
        .execute(&fx.pool)
        .await?;
    Ok(())
}

pub(super) async fn add_factory_key(fx: &Fixture) -> TestResult {
    sqlx::query("INSERT INTO model_provider_credentials (id,org_id,user_id,provider,type,data,created_at,updated_at) VALUES ('00000000-0000-4000-8000-000000000074','local',NULL,'openai-codex','api_key','{\"type\":\"api_key\",\"key\":\"synthetic-factory-openai\"}'::json,now(),now())")
        .execute(&fx.pool)
        .await?;
    Ok(())
}

async fn keyed() -> TestResult<(Fixture, Router)> {
    let fx = fixture().await?;
    crate::units::web_voice::ensure_schema(&fx.pool).await?;
    sqlx::raw_sql(FIXTURES).execute(&fx.pool).await?;
    add_factory_key(&fx).await?;
    let router = router_for(&fx).await?;
    Ok((fx, router))
}

fn is_child() -> bool {
    std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_some()
}

#[derive(Clone, Debug)]
struct Captured {
    path: String,
    authorization: String,
    body: Vec<u8>,
}

#[derive(Clone, Default)]
struct Provider {
    seen: Arc<Mutex<Vec<Captured>>>,
    calls: Arc<Mutex<HashMap<&'static str, usize>>>,
}

impl Provider {
    fn count(&self, name: &'static str) {
        if let Ok(mut calls) = self.calls.lock() {
            *calls.entry(name).or_default() += 1;
        }
    }

    fn hold(&self, started: &'static str, stopped: &'static str) -> Held {
        self.count(started);
        Held {
            provider: self.clone(),
            stopped,
        }
    }
}

struct Held {
    provider: Provider,
    stopped: &'static str,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.provider.count(self.stopped);
    }
}

fn provider_error(status: StatusCode) -> Response {
    (
        status,
        axum::Json(json!({"error": {"message": "secret provider detail"}})),
    )
        .into_response()
}

async fn answer(State(provider): State<Provider>, request: axum::extract::Request) -> Response {
    let path = request.uri().path().to_owned();
    if path == "/v1/calls" {
        return match provider.calls.lock() {
            Ok(calls) => axum::Json(json!(*calls)).into_response(),
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        };
    }
    let authorization = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let Ok(body) = to_bytes(request.into_body(), 16 * 1024 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    if let Ok(mut seen) = provider.seen.lock() {
        seen.push(Captured {
            path: path.clone(),
            authorization,
            body: body.to_vec(),
        });
    }
    let asked = |marker: &str| {
        body.windows(marker.len())
            .any(|part| part == marker.as_bytes())
    };
    if asked("reject-key") {
        return provider_error(StatusCode::UNAUTHORIZED);
    }
    if asked("rate-limit") {
        return provider_error(StatusCode::TOO_MANY_REQUESTS);
    }
    if asked("provider-error") {
        return provider_error(StatusCode::INTERNAL_SERVER_ERROR);
    }
    if path == "/v1/audio/transcriptions" {
        if asked("hang") {
            let _held = provider.hold("listen-started", "listen-stopped");
            std::future::pending::<()>().await;
        }
        return axum::Json(json!({"text": " recorded transcript "})).into_response();
    }
    if asked("hang") {
        let held = provider.hold("speak-started", "speak-stopped");
        let stream = futures_util::stream::unfold((held, true), |(held, first)| async move {
            if !first {
                std::future::pending::<()>().await;
            }
            Some((
                Ok::<_, std::io::Error>(Bytes::from_static(SPEECH)),
                (held, false),
            ))
        });
        return (
            [(header::CONTENT_TYPE, "audio/mpeg")],
            Body::from_stream(stream),
        )
            .into_response();
    }
    if asked("silence") {
        return StatusCode::OK.into_response();
    }
    if asked("too-big") {
        return Body::from(vec![0_u8; 16 * 1024 * 1024 + 1]).into_response();
    }
    ([(header::CONTENT_TYPE, "audio/mpeg")], Body::from(SPEECH)).into_response()
}

async fn recorded() -> TestResult<Vec<Captured>> {
    let provider = Provider::default();
    let app = Router::new()
        .route("/v1/{*path}", get(answer).post(answer))
        .with_state(provider.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let mut servers = tokio::task::JoinSet::new();
    servers.spawn(async move { axum::serve(listener, app).await });
    run_with_provider(&base, "not-the-stored-credential").await?;
    let seen = provider.seen.lock().map_err(|error| error.to_string())?;
    Ok(seen.clone())
}

fn multipart(parts: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, filename, bytes) in parts {
        body.extend_from_slice(
            format!("--voice\r\nContent-Disposition: form-data; name=\"{name}\"").as_bytes(),
        );
        if let Some(filename) = filename {
            body.extend_from_slice(
                format!("; filename=\"{filename}\"\r\nContent-Type: audio/wav").as_bytes(),
            );
        }
        body.extend_from_slice(b"\r\n\r\n");
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--voice--\r\n");
    body
}

async fn upload(router: &Router, body: Body) -> TestResult<(StatusCode, Value)> {
    let request = request(Method::POST, LISTEN, Some(PROJECT))
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=voice")
        .body(body)?;
    let (status, _, bytes) = finish(router, request).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn speakers_lists_the_provider_voices_of_the_selected_project() -> TestResult {
    let (_fx, router) = keyed().await?;
    for project in [PROJECT, FACTORY_PROJECT] {
        let (status, body) = voice(&router, Some(project), Method::GET, SPEAKERS, None).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!([
                {"voiceId":"alloy"},{"voiceId":"echo"},{"voiceId":"fable"},
                {"voiceId":"onyx"},{"voiceId":"nova"},{"voiceId":"shimmer"},
                {"voiceId":"ash"},{"voiceId":"coral"},{"voiceId":"sage"}
            ])
        );
    }
    Ok(())
}

#[tokio::test]
async fn listener_reports_whether_the_selected_project_can_transcribe() -> TestResult {
    let (fx, router) = keyed().await?;
    for project in [PROJECT, FACTORY_PROJECT] {
        assert_eq!(
            voice(&router, Some(project), Method::GET, LISTENER, None).await?,
            (StatusCode::OK, json!({"enabled":true}))
        );
    }
    sqlx::query("DELETE FROM model_provider_credentials")
        .execute(&fx.pool)
        .await?;
    for project in [PROJECT, FACTORY_PROJECT] {
        assert_eq!(
            voice(&router, Some(project), Method::GET, LISTENER, None).await?,
            (StatusCode::OK, json!({"enabled":false}))
        );
    }
    Ok(())
}

#[tokio::test]
async fn user_keys_configure_web_voice_but_never_factory_agent_voice() -> TestResult {
    let (fx, router) = keyed().await?;
    sqlx::query("DELETE FROM model_provider_credentials WHERE user_id IS NULL")
        .execute(&fx.pool)
        .await?;
    for project in [PROJECT, FACTORY_PROJECT, NON_FACTORY_PROJECT] {
        for (method, path, body, expected) in [
            (Method::GET, SPEAKERS, None, (StatusCode::OK, json!([]))),
            (
                Method::GET,
                LISTENER,
                None,
                (StatusCode::OK, json!({"enabled":false})),
            ),
            (
                Method::POST,
                SPEAK,
                Some(json!({"text":"hi"})),
                (
                    StatusCode::BAD_REQUEST,
                    json!({"error":"No voice provider configured"}),
                ),
            ),
            (
                Method::POST,
                LISTEN,
                Some(json!({"audio":"AQID"})),
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"No voice provider configured"}),
                ),
            ),
        ] {
            assert_eq!(
                voice(&router, Some(project), method, path, body).await?,
                expected,
                "{project} {path}"
            );
        }
    }
    let (status, settings) = send(&router, Method::GET, "/web/voice/settings", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["scope"], "user");
    assert_eq!(
        settings["effective"],
        json!({"provider":"openai","model":"whisper-1"})
    );
    let (status, live) = send(&router, Method::POST, "/web/voice/live-session", None).await?;
    assert_eq!((status, live), (StatusCode::OK, json!({"mode":"batch"})));
    Ok(())
}

#[tokio::test]
async fn speak_streams_recorded_audio_and_uses_the_fixed_failure() -> TestResult {
    if !is_child() {
        let seen = recorded().await?;
        assert!(seen.iter().all(|call| call.path == "/v1/audio/speech"
            && call.authorization == "Bearer synthetic-factory-openai"));
        let sent = |index: usize| serde_json::from_slice::<Value>(&seen[index].body);
        assert_eq!(
            sent(0)?,
            json!({"input":"hi","voice":"nova","model":"tts-1","response_format":"mp3","speed":1.2})
        );
        assert_eq!(sent(1)?["voice"], "echo");
        assert_eq!(sent(2)?["voice"], "alloy");
        assert_eq!(sent(2)?["response_format"], "wav");
        return Ok(());
    }
    let (_fx, router) = keyed().await?;
    for (body, content_type) in [
        (
            json!({"text":"hi","speakerId":"alloy","options":{"speaker":"nova","speed":1.2}}),
            "audio/mpeg",
        ),
        (json!({"text":"hi","speakerId":"echo"}), "audio/mpeg"),
        (
            json!({"text":"hi","options":{"responseFormat":"wav"}}),
            "audio/mpeg",
        ),
    ] {
        let (status, headers, bytes) =
            voice_raw(&router, Some(PROJECT), Method::POST, SPEAK, Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{bytes:?}");
        assert_eq!(headers[header::CONTENT_TYPE], content_type);
        assert_eq!(bytes.as_ref(), SPEECH);
    }
    for text in ["reject-key", "rate-limit", "silence", "too-big"] {
        assert_eq!(
            voice(
                &router,
                Some(PROJECT),
                Method::POST,
                SPEAK,
                Some(json!({"text":text})),
            )
            .await?,
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Failed to generate speech"}),
            ),
            "{text}"
        );
    }
    assert_eq!(
        voice(
            &router,
            Some(PROJECT),
            Method::POST,
            SPEAK,
            Some(json!({"text":"hi","options":{"responseFormat":"ogg"}})),
        )
        .await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Unsupported speech format."})
        )
    );
    Ok(())
}

#[tokio::test]
async fn speak_refuses_the_twenty_first_request_in_a_minute() -> TestResult {
    if !is_child() {
        assert_eq!(recorded().await?.len(), 20);
        return Ok(());
    }
    let (_fx, router) = keyed().await?;
    for _ in 0..20 {
        let (status, _, _) = voice_raw(
            &router,
            Some(PROJECT),
            Method::POST,
            SPEAK,
            Some(json!({"text":"hi"})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, headers, body) = voice_raw(
        &router,
        Some(PROJECT),
        Method::POST,
        SPEAK,
        Some(json!({"text":"hi"})),
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.contains_key(header::RETRY_AFTER));
    assert_eq!(
        serde_json::from_slice::<Value>(&body)?,
        json!({"error":"voice_rate_limited"})
    );
    Ok(())
}

#[tokio::test]
async fn listen_transcribes_json_and_uploads_and_keeps_the_failure_reason() -> TestResult {
    if !is_child() {
        let seen = recorded().await?;
        assert!(
            seen.iter()
                .all(|call| call.path == "/v1/audio/transcriptions"
                    && call.authorization == "Bearer synthetic-factory-openai")
        );
        for call in &seen[..4] {
            assert!(call.body.windows(AUDIO.len()).any(|part| part == AUDIO));
            let wire = String::from_utf8_lossy(&call.body);
            assert!(wire.contains("name=\"model\"\r\n\r\ngpt-4o-mini-transcribe\r\n"));
            assert!(wire.contains("name=\"language\"\r\n\r\nen\r\n"));
            assert!(wire.contains("filename=\"audio.wav\""));
        }
        for (marker, expected) in [("reject-key", 1), ("rate-limit", 2), ("provider-error", 2)] {
            let calls = seen
                .iter()
                .filter(|call| {
                    call.path == "/v1/audio/transcriptions"
                        && call
                            .body
                            .windows(marker.len())
                            .any(|part| part == marker.as_bytes())
                })
                .count();
            assert_eq!(calls, expected, "{marker}");
        }
        return Ok(());
    }
    let (fx, router) = keyed().await?;
    let (status, _) = send(
        &router,
        Method::PUT,
        "/web/voice/settings",
        Some(json!({"provider":"openai","model":"gpt-4o-mini-transcribe"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    drop(router);
    let router = router_for(&fx).await?;
    let transcript = (StatusCode::OK, json!({"text":"recorded transcript"}));
    for audio in [
        json!(base64::engine::general_purpose::STANDARD.encode(AUDIO)),
        json!(AUDIO),
        json!({"type":"Buffer","data":AUDIO}),
    ] {
        assert_eq!(
            voice(
                &router,
                Some(PROJECT),
                Method::POST,
                LISTEN,
                Some(json!({"audio":audio,"options":{"filetype":"wav","language":"en"}})),
            )
            .await?,
            transcript
        );
    }
    let form = multipart(&[
        ("audio", Some("clip.wav"), AUDIO),
        ("options", None, br#"{"filetype":"wav","language":"en"}"#),
    ]);
    assert_eq!(upload(&router, Body::from(form)).await?, transcript);
    let large = vec![7_u8; 3 * 1024 * 1024];
    let form = multipart(&[("audio", Some("clip.mp3"), &large)]);
    assert_eq!(upload(&router, Body::from(form)).await?, transcript);
    for (prompt, message) in [
        (
            "reject-key",
            "Transcription failed: the speech-to-text provider rejected the API key.",
        ),
        (
            "rate-limit",
            "Transcription failed: the speech-to-text provider is rate limiting requests, try again shortly.",
        ),
        (
            "provider-error",
            "Transcription failed: the speech-to-text provider is unavailable, try again shortly.",
        ),
    ] {
        assert_eq!(
            voice(
                &router,
                Some(PROJECT),
                Method::POST,
                LISTEN,
                Some(json!({"audio":"AQID","options":{"prompt":prompt}})),
            )
            .await?,
            (StatusCode::INTERNAL_SERVER_ERROR, json!({"error":message})),
            "{prompt}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn listen_refuses_malformed_uploads() -> TestResult {
    let (_fx, router) = keyed().await?;
    let invalid = |field: &str, message: &str| {
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
        )
    };
    let form = multipart(&[("options", None, b"{}")]);
    assert_eq!(
        upload(&router, Body::from(form)).await?,
        invalid(
            "audio",
            "Invalid input: expected nonoptional, received undefined"
        )
    );
    assert_eq!(
        upload(&router, Body::from("--voice\r\ntruncated")).await?,
        invalid("body", "Failed to parse multipart form data")
    );
    let form = multipart(&[("audio", Some("clip.wav"), b"")]);
    assert_eq!(
        upload(&router, Body::from(form)).await?,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid audio data."})
        )
    );
    let plain = request(Method::POST, LISTEN, Some(PROJECT))
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(r#"{"audio":"AQID"}"#))?;
    let (status, _, body) = finish(&router, plain).await?;
    assert_eq!(
        (status, serde_json::from_slice::<Value>(&body)?),
        invalid("root", "Invalid input: expected object, received undefined")
    );
    Ok(())
}

#[tokio::test]
async fn oversized_audio_is_refused_without_buffering_it() -> TestResult {
    const CHUNK: usize = 1024 * 1024;
    let (_fx, router) = keyed().await?;
    let pulled = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&pulled);
    let stream = futures_util::stream::iter((0..64).map(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok::<_, std::io::Error>(Bytes::from(vec![0_u8; CHUNK]))
    }));
    let too_large = (
        StatusCode::PAYLOAD_TOO_LARGE,
        json!({"error":"Request body too large"}),
    );
    assert_eq!(upload(&router, Body::from_stream(stream)).await?, too_large);
    assert!(pulled.load(Ordering::SeqCst) <= 10);

    let over = vec![0_u8; 8 * CHUNK + 1];
    let form = multipart(&[("audio", Some("clip.wav"), &over)]);
    assert_eq!(
        upload(&router, Body::from(form)).await?,
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Recording is too long to transcribe."})
        )
    );

    let text = "a".repeat(CHUNK);
    for (path, body) in [
        (SPEAK, json!({"text":text})),
        (LISTEN, json!({"audio":text})),
    ] {
        assert_eq!(
            voice(&router, Some(PROJECT), Method::POST, path, Some(body)).await?,
            (
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"body","message":"Invalid request body"}]})
            )
        );
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut client = tokio::net::TcpStream::connect(listener.local_addr()?).await?;
    let mut servers = tokio::task::JoinSet::new();
    servers.spawn(async move { axum::serve(listener, router).await });
    client
        .write_all(
            format!("POST {LISTEN} HTTP/1.1\r\nHost: localhost\r\nOrigin: http://localhost\r\nX-Scarlett-Project: {PROJECT}\r\nContent-Type: multipart/form-data; boundary=voice\r\nContent-Length: 1073741824\r\n\r\n")
                .as_bytes(),
        )
        .await?;
    let mut status = [0_u8; 12];
    timeout(Duration::from_secs(10), client.read_exact(&mut status)).await??;
    assert_eq!(&status, b"HTTP/1.1 413");
    Ok(())
}

async fn wait_for_call(name: &str) -> TestResult {
    let url = format!("{}/calls", std::env::var("OPENAI_BASE_URL")?);
    let client = rig_reqwest::reqwest::Client::builder().no_proxy().build()?;
    timeout(Duration::from_secs(15), async {
        loop {
            let calls: Value =
                serde_json::from_slice(&client.get(&url).send().await?.bytes().await?)?;
            if calls[name] == 1 {
                return Ok::<_, Box<dyn std::error::Error>>(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .map_err(|_| format!("provider never recorded {name}"))?
}

#[tokio::test]
async fn client_disconnect_stops_the_provider_call() -> TestResult {
    if !is_child() {
        assert_eq!(recorded().await?.len(), 2);
        return Ok(());
    }
    let (_fx, router) = keyed().await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let mut servers = tokio::task::JoinSet::new();
    servers.spawn(async move { axum::serve(listener, router).await });
    for (path, body, started, stopped) in [
        (
            LISTEN,
            json!({"audio":"AQID","options":{"prompt":"hang"}}),
            "listen-started",
            "listen-stopped",
        ),
        (
            SPEAK,
            json!({"text":"hang"}),
            "speak-started",
            "speak-stopped",
        ),
    ] {
        let body = body.to_string();
        let mut client = tokio::net::TcpStream::connect(address).await?;
        client
            .write_all(
                format!("POST {path} HTTP/1.1\r\nHost: localhost\r\nOrigin: http://localhost\r\nX-Scarlett-Project: {PROJECT}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())
                    .as_bytes(),
            )
            .await?;
        wait_for_call(started).await?;
        if path == SPEAK {
            let mut status = [0_u8; 12];
            timeout(Duration::from_secs(10), client.read_exact(&mut status)).await??;
            assert_eq!(&status, b"HTTP/1.1 200");
        }
        drop(client);
        wait_for_call(stopped).await?;
    }
    Ok(())
}

#[tokio::test]
async fn every_voice_operation_refuses_other_projects_and_remote_callers() -> TestResult {
    let (_fx, router) = keyed().await?;
    for (method, path, body) in [
        (Method::GET, SPEAKERS, None),
        (Method::GET, LISTENER, None),
        (Method::POST, SPEAK, Some(json!({"text":"hi"}))),
        (Method::POST, LISTEN, Some(json!({"audio":"AQID"}))),
    ] {
        for project in [None, Some("")] {
            assert_eq!(
                voice(&router, project, method.clone(), path, body.clone()).await?,
                (
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"})
                ),
                "{path}"
            );
        }
        for project in [
            FOREIGN_PROJECT,
            NON_FACTORY_PROJECT,
            "00000000-0000-4000-8000-000000000099",
            "not-a-project",
        ] {
            assert_eq!(
                voice(&router, Some(project), method.clone(), path, body.clone()).await?,
                (
                    StatusCode::NOT_FOUND,
                    json!({"error":"Project not found.","code":"project_not_found"})
                ),
                "{path} {project}"
            );
        }
        let remote = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method.clone())
            .uri(path)
            .header(header::HOST, "example.com")
            .header(header::ORIGIN, "https://example.com")
            .header("x-scarlett-project", PROJECT)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::empty())?;
        let (status, _, _) = finish(&router, remote).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn unknown_agents_precede_body_validation_and_wrong_routes_are_not_found() -> TestResult {
    let (_fx, router) = keyed().await?;
    for operation in ["speak", "listen"] {
        let path = format!("/api/agents/no-such-agent/voice/{operation}");
        assert_eq!(
            voice(&router, Some(PROJECT), Method::POST, &path, Some(json!({}))).await?,
            (
                StatusCode::NOT_FOUND,
                json!({"error":"Agent with id no-such-agent not found"})
            )
        );
    }
    for (method, path) in [
        (Method::GET, "/api/agents//voice/speakers"),
        (Method::POST, SPEAKERS),
        (Method::POST, LISTENER),
        (Method::GET, SPEAK),
        (Method::GET, LISTEN),
    ] {
        let (status, _, _) = voice_raw(&router, Some(PROJECT), method.clone(), path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
    }
    Ok(())
}

#[tokio::test]
async fn private_stored_agents_are_hidden_and_public_ones_answer() -> TestResult {
    let fx = fixture().await?;
    seed_project(&fx).await?;
    let router = router_for(&fx).await?;
    sqlx::query(r#"INSERT INTO scarlett_agents (id,status,"authorId",visibility,"createdAt","updatedAt") VALUES ('hidden','published','someone-else','private',now(),now()),('shared','published','someone-else','public',now(),now())"#)
        .execute(&fx.pool)
        .await?;
    for (method, operation, body, expected) in [
        (Method::GET, "speakers", None, (StatusCode::OK, json!([]))),
        (
            Method::GET,
            "listener",
            None,
            (StatusCode::OK, json!({"enabled":false})),
        ),
        (
            Method::POST,
            "speak",
            Some(json!({"text":"hi"})),
            (
                StatusCode::BAD_REQUEST,
                json!({"error":"No voice provider configured"}),
            ),
        ),
        (
            Method::POST,
            "listen",
            Some(json!({"audio":"AQID"})),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"No voice provider configured"}),
            ),
        ),
    ] {
        let path = format!("/api/agents/hidden/voice/{operation}");
        assert_eq!(
            voice(&router, Some(PROJECT), method.clone(), &path, body.clone()).await?,
            (
                StatusCode::NOT_FOUND,
                json!({"error":"Agent with id hidden not found"})
            )
        );
        let path = format!("/api/agents/shared/voice/{operation}");
        assert_eq!(
            voice(&router, Some(PROJECT), method, &path, body).await?,
            expected
        );
    }
    Ok(())
}

#[tokio::test]
async fn credential_storage_failure_is_reported_as_unavailable() -> TestResult {
    let (fx, router) = keyed().await?;
    sqlx::query("DROP TABLE model_provider_credentials CASCADE")
        .execute(&fx.pool)
        .await?;
    for (method, path, body) in [
        (Method::GET, SPEAKERS, None),
        (Method::GET, LISTENER, None),
        (Method::POST, SPEAK, Some(json!({"text":"hi"}))),
        (Method::POST, LISTEN, Some(json!({"audio":"AQID"}))),
    ] {
        let (status, body) = voice(&router, Some(PROJECT), method, path, body).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(body["error"], "voice_settings_unavailable");
    }
    Ok(())
}

const DEPRECATED_SPEAKERS: &str = "/api/agents/code-agent/speakers";
const DEPRECATED_SPEAK: &str = "/api/agents/code-agent/speak";
const DEPRECATED_LISTEN: &str = "/api/agents/code-agent/listen";

#[tokio::test]
async fn deprecated_speakers_matches_the_live_route_and_project_scope() -> TestResult {
    let (_fx, router) = keyed().await?;
    for project in [PROJECT, FACTORY_PROJECT] {
        let deprecated = voice(
            &router,
            Some(project),
            Method::GET,
            DEPRECATED_SPEAKERS,
            None,
        )
        .await?;
        assert_eq!(
            deprecated,
            voice(&router, Some(project), Method::GET, SPEAKERS, None).await?
        );
        assert_eq!(
            deprecated,
            (
                StatusCode::OK,
                json!([
                    {"voiceId":"alloy"},{"voiceId":"echo"},{"voiceId":"fable"},
                    {"voiceId":"onyx"},{"voiceId":"nova"},{"voiceId":"shimmer"},
                    {"voiceId":"ash"},{"voiceId":"coral"},{"voiceId":"sage"}
                ])
            )
        );
    }
    assert_eq!(
        voice(
            &router,
            Some(FOREIGN_PROJECT),
            Method::GET,
            DEPRECATED_SPEAKERS,
            None
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found.","code":"project_not_found"})
        )
    );
    Ok(())
}

#[tokio::test]
async fn deprecated_speak_streams_audio_and_preserves_project_scope() -> TestResult {
    if !is_child() {
        let seen = recorded().await?;
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].path, "/v1/audio/speech");
        let sent = serde_json::from_slice::<Value>(&seen[0].body)?;
        assert_eq!(
            sent,
            json!({"input":"deprecated hello","voice":"alloy","model":"tts-1","response_format":"mp3","speed":1.0})
        );
        return Ok(());
    }
    let (_fx, router) = keyed().await?;
    let (status, headers, bytes) = voice_raw(
        &router,
        Some(PROJECT),
        Method::POST,
        DEPRECATED_SPEAK,
        Some(json!({"text":"deprecated hello","speakerId":"alloy"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "audio/mpeg");
    assert_eq!(bytes.as_ref(), SPEECH);
    assert_eq!(
        voice(
            &router,
            Some(FOREIGN_PROJECT),
            Method::POST,
            DEPRECATED_SPEAK,
            Some(json!({"text":"hi"}))
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found.","code":"project_not_found"})
        )
    );
    Ok(())
}

#[tokio::test]
async fn deprecated_listen_transcribes_audio_and_preserves_project_scope() -> TestResult {
    if !is_child() {
        let seen = recorded().await?;
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].path, "/v1/audio/transcriptions");
        assert!(seen[0].body.windows(AUDIO.len()).any(|part| part == AUDIO));
        return Ok(());
    }
    let (_fx, router) = keyed().await?;
    assert_eq!(
        voice(
            &router,
            Some(PROJECT),
            Method::POST,
            DEPRECATED_LISTEN,
            Some(json!({
                "audio":base64::engine::general_purpose::STANDARD.encode(AUDIO),
                "options":{"filetype":"wav","language":"en"}
            })),
        )
        .await?,
        (StatusCode::OK, json!({"text":"recorded transcript"}))
    );
    assert_eq!(
        voice(
            &router,
            Some(FOREIGN_PROJECT),
            Method::POST,
            DEPRECATED_LISTEN,
            Some(json!({"audio":"AQID"}))
        )
        .await?,
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found.","code":"project_not_found"})
        )
    );
    Ok(())
}
