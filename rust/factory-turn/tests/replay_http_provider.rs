//! Replays `fixtures/controller_turn.json` through `HttpChatProvider` over a real
//! loopback HTTP socket. A stub server serves each captured case's scripted
//! step as the original SSE stub did (`data:` lines, then `data: [DONE]`) or as
//! the captured non-2xx answer. The request the adapter sends must match the
//! capture exactly: path, bearer authorization and JSON body. The chunks it
//! yields must equal the captured chunks, and a refusal must come back whole.

use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread;

use factory_turn::controller_chat::{CancelFlag, ChatProvider, ChatReply};
use factory_turn::http_provider::HttpChatProvider;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/controller_turn.json");
const RETRY_FIXTURE: &str = include_str!("fixtures/http_retry.json");
const API_KEY: &str = "test-key";

fn idle() -> CancelFlag {
    Arc::new(AtomicBool::new(false))
}

fn expected_request(body: Value) -> Seen {
    Seen {
        path: "/v1/chat/completions".to_owned(),
        authorization: format!("Bearer {API_KEY}"),
        body,
    }
}

/// What the stub saw for one request.
#[derive(Debug, PartialEq)]
struct Seen {
    path: String,
    authorization: String,
    body: Value,
}

/// One scripted answer: status line, content type, extra header lines and payload.
struct Reply {
    status_line: &'static str,
    content_type: &'static str,
    extra_headers: &'static str,
    payload: String,
}

impl Reply {
    fn new(status_line: &'static str, content_type: &'static str, payload: String) -> Self {
        Self {
            status_line,
            content_type,
            extra_headers: "",
            payload,
        }
    }
}

/// Answers one connection per scripted reply, in order, recording each request.
fn serve_script(
    listener: TcpListener,
    replies: Vec<Reply>,
) -> thread::JoinHandle<Result<Vec<Seen>, std::io::Error>> {
    thread::spawn(move || {
        let mut seen = Vec::new();
        for reply in replies {
            let (stream, _) = listener.accept()?;
            seen.push(answer(stream, &reply)?);
        }
        Ok(seen)
    })
}

fn answer(stream: std::net::TcpStream, reply: &Reply) -> Result<Seen, std::io::Error> {
    let mut reader = BufReader::new(stream);
    let mut path = String::new();
    let mut authorization = String::new();
    let mut length = 0_usize;
    let mut first = true;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if first {
            path = trimmed.split(' ').nth(1).unwrap_or_default().to_owned();
            first = false;
        } else if let Some((name, value)) = trimmed.split_once(':') {
            match name.to_ascii_lowercase().as_str() {
                "authorization" => authorization = value.trim().to_owned(),
                "content-length" => length = value.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    let mut raw = vec![0_u8; length];
    reader.read_exact(&mut raw)?;
    let body = serde_json::from_slice(&raw).map_err(std::io::Error::other)?;
    let mut stream = reader.into_inner();
    write!(
        stream,
        "{}\r\ncontent-type: {}\r\n{}content-length: {}\r\nconnection: close\r\n\r\n{}",
        reply.status_line,
        reply.content_type,
        reply.extra_headers,
        reply.payload.len(),
        reply.payload
    )?;
    Ok(Seen {
        path,
        authorization,
        body,
    })
}

/// Serves one request with `payload` under `status_line`.
fn serve_once(
    listener: TcpListener,
    status_line: &'static str,
    content_type: &'static str,
    payload: String,
) -> thread::JoinHandle<Result<Vec<Seen>, std::io::Error>> {
    serve_script(
        listener,
        vec![Reply::new(status_line, content_type, payload)],
    )
}

fn sse_payload(chunks: &[Value]) -> String {
    let mut out = String::new();
    for chunk in chunks {
        out.push_str(&format!("data: {chunk}\n\n"));
    }
    out.push_str("data: [DONE]\n\n");
    out
}

fn fixture_case(name: &str) -> Result<Value, Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases is not an array")?;
    cases
        .iter()
        .find(|case| case["name"] == name)
        .cloned()
        .ok_or_else(|| format!("no captured case {name}").into())
}

#[test]
fn streams_captured_turn_over_http() -> TestResult {
    let case = fixture_case("plain")?;
    let request = case["requests"][0]["body"].clone();
    let chunks = case["steps"][0]["chunks"]
        .as_array()
        .cloned()
        .ok_or("captured stream has no chunks")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = serve_once(
        listener,
        "HTTP/1.1 200 OK",
        "text/event-stream",
        sse_payload(&chunks),
    );

    let provider = HttpChatProvider::new(&base, API_KEY);
    let reply = provider
        .stream(&request, &idle())
        .map_err(|e| format!("{e:?}"))?;
    let ChatReply::Stream(iter) = reply else {
        return Err("expected a stream reply".into());
    };
    let received = iter
        .collect::<Result<Vec<Value>, _>>()
        .map_err(|e| format!("{e:?}"))?;

    let seen = server.join().map_err(|_| "stub thread panicked")??;
    assert_eq!(
        seen,
        vec![Seen {
            path: "/v1/chat/completions".to_owned(),
            authorization: format!("Bearer {API_KEY}"),
            body: request,
        }]
    );
    assert_eq!(received, chunks);
    Ok(())
}

#[test]
fn joins_multi_line_data_into_one_event() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let payload = "data: {\"id\":\"a\",\ndata: \"x\":1}\n\ndata: [DONE]\n\n".to_owned();
    let server = serve_once(listener, "HTTP/1.1 200 OK", "text/event-stream", payload);

    let provider = HttpChatProvider::new(&base, API_KEY);
    let reply = provider
        .stream(&json!({"model": "m"}), &idle())
        .map_err(|e| format!("{e:?}"))?;
    let ChatReply::Stream(iter) = reply else {
        return Err("expected a stream reply".into());
    };
    let received = iter
        .collect::<Result<Vec<Value>, _>>()
        .map_err(|e| format!("{e:?}"))?;
    server.join().map_err(|_| "stub thread panicked")??;
    assert_eq!(received, vec![json!({"id": "a", "x": 1})]);
    Ok(())
}

#[test]
fn returns_captured_refusal_whole() -> TestResult {
    let case = fixture_case("provider-error")?;
    let request = case["requests"][0]["body"].clone();
    let step = &case["steps"][0];
    let status = step["status"].as_u64().ok_or("captured status missing")?;
    let body = step["body"]
        .as_str()
        .ok_or("captured body missing")?
        .to_owned();
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = serve_once(
        listener,
        "HTTP/1.1 401 Unauthorized",
        "application/json",
        body.clone(),
    );

    let provider = HttpChatProvider::new(&base, API_KEY);
    let reply = provider
        .stream(&request, &idle())
        .map_err(|e| format!("{e:?}"))?;
    let seen = server.join().map_err(|_| "stub thread panicked")??;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].body, request);
    let ChatReply::Status {
        status: got,
        url,
        headers,
        body: got_body,
    } = reply
    else {
        return Err("expected a status reply".into());
    };
    assert_eq!(u64::from(got), status);
    assert_eq!(url, format!("{base}/chat/completions"));
    assert_eq!(
        headers.get("content-type").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(got_body, body);
    Ok(())
}

/// Each captured request is one JSON object: the body it posted, then the answer.
fn captured_requests(name: &str) -> Result<Vec<Value>, Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(RETRY_FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases is not an array")?;
    let case = cases
        .iter()
        .find(|case| case["name"] == name)
        .ok_or_else(|| format!("no captured case {name}"))?;
    Ok(case["requests"]
        .as_array()
        .cloned()
        .ok_or("requests is not an array")?)
}

/// The captured answer for one request: a status or a stream of chunks.
fn captured_reply(request: &Value) -> Result<Reply, Box<dyn Error>> {
    let status = request["status"]
        .as_u64()
        .ok_or("captured status missing")?;
    if status == 200 {
        let chunks = request["chunks"]
            .as_array()
            .ok_or("captured stream has no chunks")?;
        return Ok(Reply::new(
            "HTTP/1.1 200 OK",
            "text/event-stream",
            sse_payload(chunks),
        ));
    }
    let body = request["body_text"]
        .as_str()
        .ok_or("captured body missing")?
        .to_owned();
    Ok(Reply {
        status_line: "HTTP/1.1 503 Service Unavailable",
        content_type: "application/json",
        extra_headers: "retry-after: 0\r\n",
        payload: body,
    })
}

#[test]
fn retries_captured_503_with_same_body() -> TestResult {
    let requests = captured_requests("retry-503")?;
    let [failed, served] = requests.as_slice() else {
        return Err("expected two captured requests".into());
    };
    let body = failed["body"].clone();
    if served["body"] != body {
        return Err("captured retry does not repeat the body".into());
    }
    let chunks = served["chunks"]
        .as_array()
        .cloned()
        .ok_or("captured stream has no chunks")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let server = serve_script(
        listener,
        vec![captured_reply(failed)?, captured_reply(served)?],
    );

    let provider = HttpChatProvider::new(&base, API_KEY);
    let reply = provider
        .stream(&body, &idle())
        .map_err(|e| format!("{e:?}"))?;
    let ChatReply::Stream(iter) = reply else {
        return Err("expected a stream reply after the retry".into());
    };
    let received = iter
        .collect::<Result<Vec<Value>, _>>()
        .map_err(|e| format!("{e:?}"))?;

    let seen = server.join().map_err(|_| "stub thread panicked")??;
    assert_eq!(
        seen,
        vec![expected_request(body.clone()), expected_request(body)]
    );
    assert_eq!(received, chunks);
    Ok(())
}

#[test]
fn returns_last_503_after_two_retries() -> TestResult {
    let requests = captured_requests("retry-exhausted")?;
    let body = requests[0]["body"].clone();
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let replies = requests
        .iter()
        .map(captured_reply)
        .collect::<Result<Vec<_>, _>>()?;
    let server = serve_script(listener, replies);

    let provider = HttpChatProvider::new(&base, API_KEY);
    let reply = provider
        .stream(&body, &idle())
        .map_err(|e| format!("{e:?}"))?;
    let seen = server.join().map_err(|_| "stub thread panicked")??;
    assert_eq!(seen.len(), 3);
    assert!(seen.iter().all(|request| request.body == body));
    let ChatReply::Status {
        status, body: text, ..
    } = reply
    else {
        return Err("expected the last status after exhausted retries".into());
    };
    assert_eq!(status, 503);
    let last = requests.last().ok_or("no captured requests")?;
    assert_eq!(Some(text.as_str()), last["body_text"].as_str());
    Ok(())
}

/// Sends headers and one event, then holds the connection open until `release`
/// is dropped, so the client's next read blocks on the network.
fn serve_stalled(
    listener: TcpListener,
    release: std::sync::mpsc::Receiver<()>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
            if line.trim_end().is_empty() {
                break;
            }
            line.clear();
        }
        let mut stream = reader.into_inner();
        let head =
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
        let _ = stream.write_all(format!("{head}data: {{\"id\":\"a\"}}\n\n").as_bytes());
        let _ = stream.flush();
        let _ = release.recv();
    })
}

#[test]
fn cancel_ends_a_stream_blocked_on_the_network() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = format!("http://{}/v1", listener.local_addr()?);
    let (release, held) = std::sync::mpsc::channel();
    let server = serve_stalled(listener, held);

    let provider = HttpChatProvider::new(&base, API_KEY);
    let cancel = idle();
    let ChatReply::Stream(mut chunks) = provider
        .stream(&json!({"model": "m"}), &cancel)
        .map_err(|e| format!("{e:?}"))?
    else {
        return Err("expected a stream reply".into());
    };
    let first = chunks
        .next()
        .ok_or("no first chunk")?
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(first, json!({"id": "a"}));
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    let started = std::time::Instant::now();
    let after = chunks.next();
    let waited = started.elapsed();
    drop(release);
    server.join().map_err(|_| "stub thread panicked")?;
    assert!(
        after.is_none(),
        "a cancelled stream yields no further chunk"
    );
    assert!(
        waited < std::time::Duration::from_secs(1),
        "cancel waited {waited:?}"
    );
    Ok(())
}
