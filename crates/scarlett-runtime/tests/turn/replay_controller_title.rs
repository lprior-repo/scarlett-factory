use std::collections::BTreeMap;
use std::error::Error;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use reqwest::header::{HeaderName, HeaderValue};
use scarlett_runtime::turn::ResolvedEndpoint;
use scarlett_runtime::turn::controller_title::ControllerTitle;
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/controller_title.json");

type TestResult = Result<(), Box<dyn Error>>;

#[derive(Debug, PartialEq)]
struct SeenRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Value,
}

fn idle() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

fn answer_request(
    stream: TcpStream,
    status: u64,
    content_type: &str,
    response_body: &str,
) -> io::Result<SeenRequest> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing method"))?
        .to_owned();
    let path = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing path"))?
        .to_owned();
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid header"))?;
        headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
    }
    let body_length = headers
        .get("content-length")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing content-length"))?
        .parse::<usize>()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut request_body = vec![0; body_length];
    reader.read_exact(&mut request_body)?;
    let body = serde_json::from_slice(&request_body)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let response_bytes = response_body.as_bytes();
    write!(
        reader.get_mut(),
        "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        response_bytes.len()
    )?;
    reader.get_mut().write_all(response_bytes)?;
    Ok(SeenRequest {
        method,
        path,
        headers,
        body,
    })
}

fn serve_once(
    listener: TcpListener,
    status: u64,
    content_type: String,
    response_body: String,
) -> JoinHandle<Result<SeenRequest, io::Error>> {
    thread::spawn(move || {
        let (stream, _) = listener.accept()?;
        answer_request(stream, status, &content_type, &response_body)
    })
}

#[test]
fn replays_captured_controller_title_request_and_response() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let config = &fixture["config"];
    let model = config["model"].as_str().ok_or("missing model")?;
    let api_key = config["apiKey"].as_str().ok_or("missing API key")?;
    let transcript = config["transcript"].as_str().ok_or("missing transcript")?;
    let expected_body = fixture["request"]["body"].clone();
    let expected_path = fixture["request"]["path"]
        .as_str()
        .ok_or("missing captured request path")?;
    let status = fixture["response"]["status"]
        .as_u64()
        .ok_or("missing captured status")?;
    let content_type = fixture["response"]["contentType"]
        .as_str()
        .ok_or("missing captured response content type")?
        .to_owned();
    let response_body = fixture["response"]["body"]
        .as_str()
        .ok_or("missing captured response body")?
        .to_owned();
    let expected_title = fixture["expectedTitle"]
        .as_str()
        .ok_or("missing expected title")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}/v1", listener.local_addr()?);
    let server = serve_once(listener, status, content_type, response_body);

    let actual_title =
        ControllerTitle::new(&base_url, api_key)?.generate(model, transcript, &idle())?;
    let seen = server.join().map_err(|_| "title server panicked")??;

    assert_eq!(seen.method, "POST");
    assert_eq!(seen.path, expected_path);
    assert_eq!(
        seen.headers.get("authorization"),
        Some(&format!("Bearer {api_key}"))
    );
    assert_eq!(
        seen.headers.get("content-type").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(
        seen.headers.get("user-agent").map(String::as_str),
        Some(concat!("Scarlett/", env!("CARGO_PKG_VERSION")))
    );
    assert_eq!(seen.body, expected_body);
    assert!(seen.body.get("stream").is_none());
    assert_eq!(actual_title.as_deref(), Some(expected_title));
    Ok(())
}

#[test]
fn custom_header_reaches_the_title_request() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let config = &fixture["config"];
    let model = config["model"].as_str().ok_or("missing model")?;
    let api_key = config["apiKey"].as_str().ok_or("missing API key")?;
    let transcript = config["transcript"].as_str().ok_or("missing transcript")?;
    let status = fixture["response"]["status"]
        .as_u64()
        .ok_or("missing captured status")?;
    let content_type = fixture["response"]["contentType"]
        .as_str()
        .ok_or("missing captured response content type")?;
    let response_body = fixture["response"]["body"]
        .as_str()
        .ok_or("missing captured response body")?;
    let expected_title = fixture["expectedTitle"]
        .as_str()
        .ok_or("missing expected title")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}/v1", listener.local_addr()?);
    let server = serve_once(
        listener,
        status,
        content_type.to_owned(),
        response_body.to_owned(),
    );
    let endpoint = ResolvedEndpoint::resolve(&base_url, "/chat/completions")?
        .with_header(
            HeaderName::from_static("authorization"),
            HeaderValue::from_str(&format!("Bearer {api_key}"))?,
        )
        .with_header(
            HeaderName::from_static("content-type"),
            HeaderValue::from_str("application/json")?,
        )
        .with_header(
            HeaderName::from_static("x-title-source"),
            HeaderValue::from_str("handoff")?,
        );
    let actual_title =
        ControllerTitle::with_endpoint(endpoint).generate(model, transcript, &idle())?;
    let seen = server.join().map_err(|_| "title server panicked")??;
    assert_eq!(
        seen.headers.get("x-title-source").map(String::as_str),
        Some("handoff")
    );
    assert_eq!(
        seen.headers.get("authorization").map(String::as_str),
        Some(format!("Bearer {api_key}").as_str())
    );
    assert_eq!(
        seen.headers.get("content-type").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(actual_title.as_deref(), Some(expected_title));
    Ok(())
}

#[test]
fn pre_canceled_title_request_never_reaches_the_peer() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let config = &fixture["config"];
    let model = config["model"].as_str().ok_or("missing model")?;
    let api_key = config["apiKey"].as_str().ok_or("missing API key")?;
    let transcript = config["transcript"].as_str().ok_or("missing transcript")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}/v1", listener.local_addr()?);
    let (seen_tx, seen_rx) = mpsc::sync_channel(1);
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let peer = thread::spawn(move || title_cancel_peer(listener, seen_tx, release_rx));
    let cancel = Arc::new(AtomicBool::new(true));
    let result = ControllerTitle::new(&base_url, api_key)?.generate(model, transcript, &cancel);
    match result {
        Ok(title) => return Err(format!("pre-canceled title returned {title:?}").into()),
        Err(error) => assert!(error.to_string().contains("cancelled")),
    }
    assert!(matches!(
        seen_rx.recv_timeout(Duration::from_millis(200)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    release_tx.send(()).ok();
    peer.join().map_err(|_| "title peer panicked")??;
    Ok(())
}

fn title_cancel_peer(
    listener: TcpListener,
    seen: mpsc::SyncSender<SeenRequest>,
    release: mpsc::Receiver<()>,
) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let request = answer_request(stream, 200, "application/json", "")?;
                seen.send(request).map_err(std::io::Error::other)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if release.try_recv().is_ok() {
                    return Ok(());
                }
                if Instant::now() >= deadline {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    }
}

#[test]
fn single_line_json_above_sse_line_limit_is_still_buffered() -> TestResult {
    let padding = "x".repeat(300 * 1024);
    let response_body = format!(
        "{{\"choices\":[{{\"finish_reason\":\"stop\",\"index\":0,\"message\":{{\"content\":\"{padding}\",\"role\":\"assistant\"}}}}],\"created\":1700000000,\"id\":\"chatcmpl_large\",\"model\":\"echo\",\"object\":\"chat.completion\"}}"
    );
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base_url = format!("http://{}/v1", listener.local_addr()?);
    let server = serve_once(listener, 200, "application/json".to_owned(), response_body);
    let title = ControllerTitle::new(&base_url, "test-key")?.generate(
        "echo",
        "User: large title\nAssistant: ok",
        &idle(),
    )?;
    assert_eq!(title.as_deref(), Some(padding.as_str()));
    server.join().map_err(|_| "title server panicked")??;
    Ok(())
}
