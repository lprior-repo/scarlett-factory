use super::{
    Failure, MISTRAL, OpenAIConfig, reqwest, transcribe_deepgram_at, transcribe_multipart,
    transcription_request,
};
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse as _, Response};
use axum::{Router, serve};
use futures_util::{StreamExt, stream};
use serde_json::json;
use std::convert::Infallible;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::task::Poll;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);
const BINARY_AUDIO: &[u8] = b"\x00\xff\r\n--not-the-boundary\r\n\x80\r\n";
const KEY: &str = "synthetic-key";

struct Upload {
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    model: String,
    filename: String,
    file_type: String,
    audio: Bytes,
}

impl Upload {
    async fn read(request: Request) -> Self {
        let (request, body) = request.into_parts();
        let boundary =
            multer::parse_boundary(request.headers[header::CONTENT_TYPE].to_str().unwrap())
                .expect("multipart Content-Type with boundary");
        let mut parts = multer::Multipart::with_constraints(
            body.into_data_stream(),
            boundary,
            multer::Constraints::new().size_limit(multer::SizeLimit::new().whole_stream(4096)),
        );
        let model = parts.next_field().await.unwrap().expect("model part");
        assert_eq!(model.name(), Some("model"));
        assert_eq!(model.file_name(), None);
        let model = model.text().await.unwrap();
        let file = parts.next_field().await.unwrap().expect("file part");
        assert_eq!(file.name(), Some("file"));
        let filename = file.file_name().expect("filename").to_owned();
        let file_type = file.content_type().expect("file Content-Type").to_string();
        let audio = file.bytes().await.unwrap();
        assert!(parts.next_field().await.unwrap().is_none());
        Self {
            method: request.method,
            uri: request.uri,
            headers: request.headers,
            model,
            filename,
            file_type,
            audio,
        }
    }

}

struct Fixture {
    base: String,
    uploads: mpsc::Receiver<Upload>,
    _server: JoinSet<std::io::Result<()>>,
}

impl Fixture {
    async fn start(reply: impl Fn() -> Response + Clone + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1/", listener.local_addr().unwrap());
        let (captured, uploads) = mpsc::channel(2);
        let app = Router::new().fallback(move |request: Request| {
            let captured = captured.clone();
            let reply = reply.clone();
            async move {
                if is_multipart(&request) {
                    assert!(captured.try_send(Upload::read(request).await).is_ok());
                }
                reply()
            }
        });
        let mut server = JoinSet::new();
        server.spawn(async move { serve(listener, app).await });
        Self {
            base,
            uploads,
            _server: server,
        }
    }
}

fn is_multipart(request: &Request) -> bool {
    request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("multipart/form-data"))
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .build()
        .unwrap()
}

async fn upload(base: &str, client: &reqwest::Client, audio: &[u8]) -> Result<String, Failure> {
    transcribe_multipart(
        client, OpenAIConfig::new(KEY).with_base_url(base), "whisper-1",
        transcription_request(Bytes::copy_from_slice(audio), "webm", None, false), false,
    ).await
}

fn reply(media_type: &'static str, body: Body) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, media_type)
        .body(body)
        .unwrap()
}

#[tokio::test]
async fn json_shaped_reply_requires_a_json_media_type() {
    let client = client();
    for media_type in ["text/plain", "application/vnd.speech+json; charset=utf-8"] {
        let mut fixture =
            Fixture::start(move || reply(media_type, Body::from(r#"{"text":"  valid text  "}"#)))
                .await;
        let result = timeout(WAIT, upload(&fixture.base, &client, BINARY_AUDIO))
            .await
            .unwrap();
        let upload = fixture.uploads.try_recv().expect("one upload");
        assert_eq!(upload.audio.as_ref(), BINARY_AUDIO);
        if media_type == "text/plain" {
            assert_eq!(
                result.unwrap_err().reason(),
                "the speech-to-text provider returned an error"
            );
        } else {
            assert_eq!(result.unwrap(), "valid text");
        }
    }
}

struct CloseSignal(Option<oneshot::Sender<()>>);

impl Drop for CloseSignal {
    fn drop(&mut self) {
        if let Some(signal) = self.0.take() {
            let _ = signal.send(());
        }
    }
}

#[tokio::test]
async fn dropping_transcription_closes_the_pending_provider_body() {
    let (body_polled, polling_body) = oneshot::channel();
    let (body_dropped, closed) = oneshot::channel();
    let signals = std::sync::Arc::new(std::sync::Mutex::new(Some((body_polled, body_dropped))));
    let mut fixture = Fixture::start(move || {
        let (body_polled, body_dropped) = signals.lock().unwrap().take().expect("only one request");
        let close = CloseSignal(Some(body_dropped));
        let mut body_polled = Some(body_polled);
        let tail = stream::poll_fn(move |_| {
            let _close = &close;
            if let Some(signal) = body_polled.take() {
                signal.send(()).expect("waiting for the partial response");
            }
            Poll::Pending::<Option<Result<Bytes, Infallible>>>
        });
        let prefix = stream::iter([Ok(Bytes::from_static(b"{\"text\":\""))]);
        reply("application/json", Body::from_stream(prefix.chain(tail)))
    })
    .await;
    let client = client();
    let mut operation = Box::pin(upload(&fixture.base, &client, BINARY_AUDIO));
    timeout(WAIT, async {
        tokio::select! {
            result = &mut operation => panic!("transcription completed before cancellation: {result:?}"),
            polled = polling_body => polled.expect("provider started sending the response"),
        }
    })
    .await
    .unwrap();
    let seen = fixture
        .uploads
        .try_recv()
        .expect("uploaded before cancellation");
    assert_eq!(seen.audio.as_ref(), BINARY_AUDIO);
    drop(operation);
    timeout(WAIT, closed)
        .await
        .expect("cancellation closes the upstream body")
        .unwrap();
}

#[tokio::test]
async fn deepgram_failures_use_the_shared_classifier_status() {
    let client = client();
    for (status, reason) in [
        (
            StatusCode::UNAUTHORIZED,
            "the speech-to-text provider rejected the API key",
        ),
        (
            StatusCode::TOO_MANY_REQUESTS,
            "the speech-to-text provider is rate limiting requests, try again shortly",
        ),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "the speech-to-text provider is unavailable, try again shortly",
        ),
    ] {
        let fixture = Fixture::start(move || {
            (
                status,
                axum::Json(json!({"message":"secret provider detail"})),
            )
                .into_response()
        })
        .await;
        let failure = timeout(
            WAIT,
            transcribe_deepgram_at(&client, &fixture.base, KEY, "nova-3", Bytes::from_static(BINARY_AUDIO)),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert_eq!(failure.reason(), reason, "{status}");
        assert!(!failure.reason().contains("secret provider detail"));
    }
}

#[tokio::test]
async fn mistral_transcription_preserves_audio_and_file_media_type() {
    for (extension, media_type) in [
        ("wav", "audio/wav"),
        ("mp3", "audio/mpeg"),
        ("mp4", "video/mp4"),
        ("webm", "application/octet-stream"),
    ] {
        let mut fixture = Fixture::start(|| axum::Json(json!({"text":" sample ","model":"voxtral-mini-latest","language":"en"})).into_response()).await;
        let result = timeout(WAIT, transcribe_multipart(
            &client(), OpenAIConfig::with_key(&MISTRAL, KEY).with_base_url(fixture.base.trim_end_matches("/v1/")),
            "voxtral-mini-latest", transcription_request(Bytes::from_static(BINARY_AUDIO), extension, None, true), true,
        )).await.unwrap().unwrap();
        assert_eq!(result, "sample");
        let upload = fixture.uploads.try_recv().expect("one upload");
        assert_eq!(upload.method, Method::POST);
        assert_eq!(upload.uri.path(), "/v1/audio/transcriptions");
        assert_eq!(upload.headers[header::AUTHORIZATION], "Bearer synthetic-key");
        assert_eq!(upload.model, "voxtral-mini-latest");
        assert_eq!(upload.filename, format!("audio.{extension}"));
        assert_eq!(upload.file_type, media_type);
        assert_eq!(upload.audio.as_ref(), BINARY_AUDIO);
    }
}

#[tokio::test]
async fn transcription_retries_once_and_honors_an_explicit_no_retry() {
    let client = client();
    for (should_retry, expected_calls) in [("true", 2), ("false", 1)] {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let fixture = Fixture::start(move || {
            seen.fetch_add(1, Ordering::Relaxed);
            (
                StatusCode::TOO_MANY_REQUESTS,
                [("x-should-retry", should_retry), ("retry-after-ms", "0")],
                axum::Json(json!({"error":{"message":"private billing detail","code":"insufficient_quota"}})),
            ).into_response()
        }).await;
        let failure = timeout(WAIT, upload(&fixture.base, &client, BINARY_AUDIO))
            .await.unwrap().unwrap_err();
        assert_eq!(failure.reason(), "the speech-to-text provider account is out of credit");
        assert_eq!(calls.load(Ordering::Relaxed), expected_calls);
    }
}

#[tokio::test]
async fn transcription_rejects_an_oversized_chunked_receipt() {
    const CHUNK_BYTES: usize = 64 * 1024;
    const CAP: usize = scarlett_runtime::turn::rig_http::once::MAX_ONCE_BODY_BYTES;
    let fixture = Fixture::start(|| {
        let chunk = Bytes::from(vec![b'a'; CHUNK_BYTES]);
        let prefix = stream::iter([Ok::<_, Infallible>(Bytes::from_static(b"{\"text\":\""))]);
        let data = stream::iter((0..CAP / CHUNK_BYTES).map(move |_| Ok(chunk.clone())));
        let end = stream::iter([Ok(Bytes::from_static(b"\"}"))]);
        reply("application/json", Body::from_stream(prefix.chain(data).chain(end)))
    }).await;
    let failure = timeout(WAIT, upload(&fixture.base, &client(), BINARY_AUDIO))
        .await.unwrap().unwrap_err();
    assert_eq!(failure.reason(), "the speech-to-text provider returned an error");
}
