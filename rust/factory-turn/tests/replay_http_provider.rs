//! Replays `fixtures/controller_turn.json` through `HttpChatProvider` over a real
//! loopback HTTP socket. A stub server serves each captured case's scripted
//! step as the original SSE stub did (`data:` lines, then `data: [DONE]`) or as
//! the captured non-2xx answer. The request the adapter sends must match the
//! capture exactly: path, bearer authorization and JSON body. The chunks it
//! yields must equal the captured chunks, and a refusal must come back whole.

use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::thread;

use factory_turn::controller_chat::{ChatProvider, ChatReply};
use factory_turn::http_provider::HttpChatProvider;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/controller_turn.json");
const API_KEY: &str = "test-key";

/// What the stub saw for one request.
#[derive(Debug, PartialEq)]
struct Seen {
    path: String,
    authorization: String,
    body: Value,
}

/// Serves one request with `response` (raw HTTP bytes after the headers).
fn serve_once(
    listener: TcpListener,
    status_line: &'static str,
    content_type: &'static str,
    payload: String,
) -> thread::JoinHandle<Result<Seen, std::io::Error>> {
    thread::spawn(move || {
        let (stream, _) = listener.accept()?;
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
            "{status_line}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{payload}",
            payload.len()
        )?;
        Ok(Seen {
            path,
            authorization,
            body,
        })
    })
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
    let reply = provider.stream(&request).map_err(|e| format!("{e:?}"))?;
    let ChatReply::Stream(iter) = reply else {
        return Err("expected a stream reply".into());
    };
    let received = iter
        .collect::<Result<Vec<Value>, _>>()
        .map_err(|e| format!("{e:?}"))?;

    let seen = server.join().map_err(|_| "stub thread panicked")??;
    assert_eq!(
        seen,
        Seen {
            path: "/v1/chat/completions".to_owned(),
            authorization: format!("Bearer {API_KEY}"),
            body: request,
        }
    );
    assert_eq!(received, chunks);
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
    let reply = provider.stream(&request).map_err(|e| format!("{e:?}"))?;
    let seen = server.join().map_err(|_| "stub thread panicked")??;
    assert_eq!(seen.body, request);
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
