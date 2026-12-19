use super::{Failure, multipart, reqwest, transcribe_openai};
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::Response;
use axum::{Router, serve};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::convert::Infallible;
use std::task::Poll;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);
const SAVED_AUDIO: [u8; 12] = [1; 12];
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

    fn compare_recording(&self, saved: &Value) {
        let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &self.audio);
        let sha1 = digest
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert_eq!(self.method.as_str(), saved["method"]);
        assert_eq!(self.uri.path(), saved["path"]);
        assert_eq!(self.uri.query(), None);
        assert_eq!(
            self.headers[header::AUTHORIZATION].to_str().unwrap(),
            saved["authorization"]
        );
        assert_eq!(
            self.headers[header::USER_AGENT].to_str().unwrap(),
            saved["userAgent"]
        );
        assert_eq!(self.headers[header::ACCEPT], "application/json");
        assert_eq!(
            json!([
                {"name": "model", "value": self.model},
                {"name": "file", "filename": self.filename, "type": self.file_type,
                 "length": self.audio.len(), "sha1": sha1},
            ]),
            saved["parts"],
        );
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
                assert!(captured.try_send(Upload::read(request).await).is_ok());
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

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .build()
        .unwrap()
}

async fn upload(base: &str, client: &reqwest::Client, audio: &[u8]) -> Result<String, Failure> {
    transcribe_openai(client, base, KEY, "whisper-1", audio, "webm", None).await
}

#[tokio::test]
async fn multipart_and_decoded_result_match_saved_openai_cases() {
    let rows: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../rust/parity/web-voice-provider-original.json"
    ))
    .unwrap();
    let client = client();
    for (name, media_type, body) in [
        (
            "openai_ok",
            "application/json; charset=utf-8",
            r#"{"text":"  hello  "}"#,
        ),
        (
            "openai_object_text",
            "application/json",
            r#"{"text":{"nested":true}}"#,
        ),
        ("openai_unreadable_json", "application/json", "not json"),
        ("openai_plain_text", "text/plain", "hello there"),
        ("openai_empty_object", "application/json", "{}"),
        ("openai_null_body", "application/json", "null"),
    ] {
        let row = rows
            .iter()
            .find(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("missing saved case {name}"));
        let mut fixture = Fixture::start(move || reply(media_type, Body::from(body))).await;
        let result = timeout(WAIT, upload(&fixture.base, &client, &SAVED_AUDIO))
            .await
            .unwrap();
        fixture
            .uploads
            .try_recv()
            .expect("one upload")
            .compare_recording(&row["requests"][0]);
        assert!(
            matches!(
                fixture.uploads.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ),
            "{name} retried"
        );
        match row["outcome"].get("ok") {
            Some(ok) => assert_eq!(result.unwrap(), ok["text"], "{name}"),
            None => assert_eq!(
                result.unwrap_err().reason(),
                row["outcome"]["reason"],
                "{name}"
            ),
        }
    }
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
async fn mistral_encoder_preserves_audio_and_file_media_type() {
    for (extension, media_type) in [
        ("wav", "audio/wav"),
        ("mp3", "audio/mpeg"),
        ("mp4", "video/mp4"),
        ("webm", "application/octet-stream"),
    ] {
        let body = multipart::mistral("voxtral-mini-latest", BINARY_AUDIO, extension);
        let request = axum::http::Request::builder()
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={}", body.boundary),
            )
            .body(Body::from(body.bytes))
            .unwrap();
        let upload = Upload::read(request).await;
        assert_eq!(upload.model, "voxtral-mini-latest");
        assert_eq!(upload.filename, format!("audio.{extension}"));
        assert_eq!(upload.file_type, media_type);
        assert_eq!(upload.audio.as_ref(), BINARY_AUDIO);
    }
}
