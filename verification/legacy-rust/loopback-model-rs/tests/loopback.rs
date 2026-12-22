use std::error::Error;
use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;

use loopback_model_rs::FixtureResponse;
use loopback_model_rs::Fixtures;
use loopback_model_rs::spawn;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

type TestResult<T> = Result<T, Box<dyn Error>>;

const HEAD_SEPARATOR: &[u8] = b"\r\n\r\n";

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn body_text(&self) -> TestResult<String> {
        Ok(String::from_utf8(self.body.clone())?)
    }
}

async fn read_line(stream: &mut TcpStream, pending: &mut Vec<u8>) -> TestResult<Vec<u8>> {
    loop {
        if let Some(position) = pending.iter().position(|byte| *byte == b'\n') {
            let line = pending[..=position].to_vec();
            pending.drain(..=position);
            return Ok(line);
        }
        let mut buf = [0u8; 4096];
        let read = stream.read(&mut buf).await?;
        assert!(read > 0, "connection closed mid-stream");
        pending.extend_from_slice(&buf[..read]);
    }
}

async fn read_chunked_body(stream: &mut TcpStream, pending: &mut Vec<u8>) -> TestResult<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line = read_line(stream, pending).await?;
        let line = String::from_utf8(line)?;
        let line = line.trim_end_matches(['\r', '\n']);
        let size = usize::from_str_radix(line.split(';').next().map_or("0", |part| part), 16)?;
        if size == 0 {
            loop {
                let trailer = read_line(stream, pending).await?;
                if trailer.iter().all(|byte| *byte == b'\r' || *byte == b'\n') {
                    break;
                }
            }
            break;
        }
        let mut data = vec![0u8; size];
        let mut filled = 0;
        while filled < size {
            if pending.is_empty() {
                let mut buf = [0u8; 4096];
                let read = stream.read(&mut buf).await?;
                assert!(read > 0, "connection closed mid-chunk");
                pending.extend_from_slice(&buf[..read]);
            } else {
                let take = std::cmp::min(pending.len(), size - filled);
                data[filled..filled + take].copy_from_slice(&pending[..take]);
                pending.drain(..take);
                filled += take;
            }
        }
        body.extend_from_slice(&data);
        let _ = read_line(stream, pending).await?;
    }
    Ok(body)
}

async fn reply(address: SocketAddr, method: &str, path: &str, body: &[u8]) -> TestResult<Reply> {
    let mut stream = TcpStream::connect(address).await?;
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;

    let mut raw_head = Vec::new();
    let split = loop {
        if let Some(position) = raw_head
            .windows(HEAD_SEPARATOR.len())
            .position(|window| window == HEAD_SEPARATOR)
        {
            break position;
        }
        let mut buf = [0u8; 1024];
        let read = stream.read(&mut buf).await?;
        assert!(read > 0, "connection closed before headers completed");
        raw_head.extend_from_slice(&buf[..read]);
    };
    let mut pending = raw_head[split + HEAD_SEPARATOR.len()..].to_vec();
    let head_text = String::from_utf8(raw_head[..split].to_vec())?;

    let mut lines = head_text.lines();
    let status_line = lines.next().ok_or("response status line missing")?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .ok_or("response status code missing")?
        .parse()?;
    let headers: Vec<(String, String)> = head_text
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect();
    let content_length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok());
    let chunked = headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("transfer-encoding") && value.contains("chunked")
    });
    let body_bytes = match content_length {
        Some(length) => {
            let mut body_bytes = std::mem::take(&mut pending);
            let remaining = length.saturating_sub(body_bytes.len());
            let mut tail = vec![0u8; remaining];
            if remaining > 0 {
                stream.read_exact(&mut tail).await?;
            }
            body_bytes.extend_from_slice(&tail);
            body_bytes
        }
        None if chunked => read_chunked_body(&mut stream, &mut pending).await?,
        None => {
            let mut body_bytes = std::mem::take(&mut pending);
            stream.read_to_end(&mut body_bytes).await?;
            body_bytes
        }
    };
    Ok(Reply {
        status,
        headers,
        body: body_bytes,
    })
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn shipped_fixtures() -> TestResult<Fixtures> {
    Ok(Fixtures::load_dir(&fixtures_dir())?)
}

fn stream_request(content: &str) -> Value {
    json!({
        "model": "loopback-replay",
        "messages": [{"role": "user", "content": content}],
        "stream": true,
    })
}

fn expected_stream_bytes(chunks: &[Value]) -> TestResult<Vec<u8>> {
    let mut text = String::new();
    for chunk in chunks {
        text.push_str(&format!("data: {}\n\n", serde_json::to_string(chunk)?));
    }
    text.push_str("data: [DONE]\n\n");
    Ok(text.into_bytes())
}

fn stream_chunks(response: &FixtureResponse) -> TestResult<&[Value]> {
    match response {
        FixtureResponse::Stream { chunks } => Ok(chunks),
        other => Err(format!("expected a stream fixture, got {other:?}").into()),
    }
}

#[tokio::test]
async fn stream_text_fixture_serves_exact_sse_bytes() -> TestResult<()> {
    let fixtures = shipped_fixtures()?;
    let (address, _handle) = spawn(fixtures.clone()).await?;
    let request = stream_request("Stream the replay text.");
    let entry = fixtures.find(&request).ok_or("stream fixture missing")?;
    let expected = expected_stream_bytes(stream_chunks(entry.response())?)?;
    let reply = reply(
        address,
        "POST",
        "/v1/chat/completions",
        request.to_string().as_bytes(),
    )
    .await?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("text/event-stream"));
    assert_eq!(reply.body, expected);
    assert!(
        reply.body_text()?.contains("Loopback replay stream."),
        "{:?}",
        reply.body_text()?
    );
    Ok(())
}

#[tokio::test]
async fn oversized_body_is_refused() -> TestResult<()> {
    let fixtures = shipped_fixtures()?;
    let (address, _handle) = spawn(fixtures).await?;
    let body = vec![b'x'; 4 * 1024 * 1024 + 1];
    let reply = reply(address, "POST", "/v1/chat/completions", &body).await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.body_text()?,
        r#"{"error":{"message":"request body exceeds the loopback limit","type":"invalid_request_error","code":"body_too_large","param":null}}"#
    );
    Ok(())
}

#[tokio::test]
async fn tool_call_fixture_serves_exact_sse_bytes_with_tool_call() -> TestResult<()> {
    let fixtures = shipped_fixtures()?;
    let (address, _handle) = spawn(fixtures.clone()).await?;
    let request = stream_request("Run the cargo test tool.");
    let entry = fixtures.find(&request).ok_or("tool call fixture missing")?;
    let expected = expected_stream_bytes(stream_chunks(entry.response())?)?;
    let reply = reply(
        address,
        "POST",
        "/v1/chat/completions",
        request.to_string().as_bytes(),
    )
    .await?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, expected);
    let text = reply.body_text()?;
    assert!(text.ends_with("data: [DONE]\n\n"));
    let events: Vec<Value> = text
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]")
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<Value>, _>>()?;
    assert_eq!(events.len(), 3);
    assert_eq!(
        events[0]["choices"][0]["delta"]["role"].as_str(),
        Some("assistant")
    );
    let call = &events[1]["choices"][0]["delta"]["tool_calls"][0];
    assert_eq!(call["index"].as_i64(), Some(0));
    assert_eq!(call["id"].as_str(), Some("call_loopback_tool_1"));
    assert_eq!(call["type"].as_str(), Some("function"));
    assert_eq!(call["function"]["name"].as_str(), Some("run_cargo_test"));
    assert_eq!(
        call["function"]["arguments"].as_str(),
        Some(r#"{"package":"factory-sandbox"}"#)
    );
    assert_eq!(
        events[2]["choices"][0]["finish_reason"].as_str(),
        Some("tool_calls")
    );
    Ok(())
}

#[tokio::test]
async fn refusal_fixture_returns_openai_error_body() -> TestResult<()> {
    let fixtures = Fixtures::from_jsonl(
        r#"{"match":{"model":"loopback-replay"},"response":{"kind":"error","status":400,"message":"messages must not be empty","type":"invalid_request_error","code":"empty_messages"}}"#,
    )?;
    let (address, _handle) = spawn(fixtures).await?;
    let request = json!({"model": "loopback-replay", "messages": []});
    let reply = reply(
        address,
        "POST",
        "/v1/chat/completions",
        request.to_string().as_bytes(),
    )
    .await?;
    assert_eq!(reply.status, 400);
    assert_eq!(reply.header("content-type"), Some("application/json"));
    assert_eq!(
        reply.body_text()?,
        r#"{"error":{"message":"messages must not be empty","type":"invalid_request_error","code":"empty_messages","param":null}}"#
    );
    Ok(())
}

#[tokio::test]
async fn non_fixture_request_returns_deterministic_404() -> TestResult<()> {
    let fixtures = shipped_fixtures()?;
    let (address, _handle) = spawn(fixtures).await?;
    let request = stream_request("Something no fixture declares.");
    let body = request.to_string().into_bytes();
    let first = reply(address, "POST", "/v1/chat/completions", &body).await?;
    let second = reply(address, "POST", "/v1/chat/completions", &body).await?;
    assert_eq!(first.status, 404);
    assert_eq!(first.status, second.status);
    assert_eq!(first.body, second.body);
    assert_eq!(
        first.body_text()?,
        r#"{"error":{"message":"no fixture matches the request","type":"invalid_request_error","code":"fixture_not_found","param":null}}"#
    );
    Ok(())
}

#[tokio::test]
async fn malformed_json_returns_invalid_json_error() -> TestResult<()> {
    let fixtures = shipped_fixtures()?;
    let (address, _handle) = spawn(fixtures).await?;
    let reply = reply(address, "POST", "/v1/chat/completions", b"{not json").await?;
    assert_eq!(reply.status, 400);
    assert_eq!(
        reply.body_text()?,
        r#"{"error":{"message":"request body is not valid JSON","type":"invalid_request_error","code":"invalid_json","param":null}}"#
    );
    Ok(())
}

#[tokio::test]
async fn completion_fixture_returns_exact_json() -> TestResult<()> {
    let fixtures = Fixtures::from_jsonl(
        r#"{"match":{"model":"loopback-replay","messages":[{"role":"user","content":"Give the answer."}]},"response":{"kind":"completion","completion":{"id":"chatcmpl_loopback_completion_1","object":"chat.completion","created":1700000000,"model":"loopback-replay","choices":[{"index":0,"message":{"role":"assistant","content":"Loopback answer."},"finish_reason":"stop"}]}}}"#,
    )?;
    let (address, _handle) = spawn(fixtures).await?;
    let request = stream_request("Give the answer.");
    let reply = reply(
        address,
        "POST",
        "/v1/chat/completions",
        request.to_string().as_bytes(),
    )
    .await?;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.body_text()?,
        r#"{"id":"chatcmpl_loopback_completion_1","object":"chat.completion","created":1700000000,"model":"loopback-replay","choices":[{"index":0,"message":{"role":"assistant","content":"Loopback answer."},"finish_reason":"stop"}]}"#
    );
    Ok(())
}

#[tokio::test]
async fn models_endpoint_lists_shipped_fixture_models() -> TestResult<()> {
    let fixtures = shipped_fixtures()?;
    let (address, _handle) = spawn(fixtures).await?;
    let reply = reply(address, "GET", "/v1/models", b"").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("application/json"));
    assert_eq!(
        reply.body_text()?,
        r#"{"object":"list","data":[{"id":"loopback-replay","object":"model","created":1700000000,"owned_by":"loopback"}]}"#
    );
    Ok(())
}

#[tokio::test]
async fn models_endpoint_sorts_and_dedupes_models() -> TestResult<()> {
    let fixtures = Fixtures::from_jsonl(concat!(
        r#"{"match":{"model":"zeta"},"response":{"kind":"completion","completion":{"id":"x"}}}"#,
        "\n",
        r#"{"match":{"model":"zeta"},"response":{"kind":"completion","completion":{"id":"y"}}}"#,
        "\n",
        r#"{"match":{"model":"alpha"},"response":{"kind":"completion","completion":{"id":"z"}}}"#,
        "\n",
    ))?;
    assert_eq!(
        fixtures.model_ids(),
        vec!["alpha".to_owned(), "zeta".to_owned()]
    );
    let (address, _handle) = spawn(fixtures).await?;
    let reply = reply(address, "GET", "/v1/models", b"").await?;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.body_text()?,
        r#"{"object":"list","data":[{"id":"alpha","object":"model","created":1700000000,"owned_by":"loopback"},{"id":"zeta","object":"model","created":1700000000,"owned_by":"loopback"}]}"#
    );
    Ok(())
}

#[tokio::test]
async fn unknown_path_returns_openai_not_found() -> TestResult<()> {
    let fixtures = shipped_fixtures()?;
    let (address, _handle) = spawn(fixtures).await?;
    let reply = reply(address, "GET", "/nope", b"").await?;
    assert_eq!(reply.status, 404);
    assert_eq!(
        reply.body_text()?,
        r#"{"error":{"message":"unsupported path: /nope","type":"invalid_request_error","code":"not_found","param":null}}"#
    );
    Ok(())
}

#[tokio::test]
async fn use_limited_fixtures_serve_in_order_then_404() -> TestResult<()> {
    let fixtures = Fixtures::from_jsonl(concat!(
        r#"{"match":{"model":"ordered"},"times":1,"response":{"kind":"completion","completion":{"id":"first"}}}"#,
        "\n",
        r#"{"match":{"model":"ordered"},"times":1,"response":{"kind":"completion","completion":{"id":"second"}}}"#,
        "\n",
    ))?;
    let (address, _handle) = spawn(fixtures).await?;
    let request = json!({"model": "ordered", "stream": true}).to_string();
    let first = reply(address, "POST", "/v1/chat/completions", request.as_bytes()).await?;
    assert_eq!(first.status, 200);
    assert_eq!(first.body_text()?, r#"{"id":"first"}"#);
    let second = reply(address, "POST", "/v1/chat/completions", request.as_bytes()).await?;
    assert_eq!(second.status, 200);
    assert_eq!(second.body_text()?, r#"{"id":"second"}"#);
    let third = reply(address, "POST", "/v1/chat/completions", request.as_bytes()).await?;
    assert_eq!(third.status, 404);
    assert!(third.body_text()?.contains("fixture_not_found"));
    Ok(())
}

#[tokio::test]
async fn match_contains_requires_the_tool_result_in_the_follow_up_request() -> TestResult<()> {
    let fixtures = Fixtures::from_jsonl(concat!(
        r#"{"match":{"model":"tool"},"times":1,"response":{"kind":"completion","completion":{"id":"call"}}}"#,
        "\n",
        r#"{"match":{"model":"tool"},"matchContains":{"messages":"test result: ok"},"times":1,"response":{"kind":"completion","completion":{"id":"final"}}}"#,
        "\n",
    ))?;
    let (address, _handle) = spawn(fixtures).await?;
    let first = json!({"model":"tool","messages":[{"role":"user","content":"go"}]}).to_string();
    let first_reply = reply(address, "POST", "/v1/chat/completions", first.as_bytes()).await?;
    assert_eq!(first_reply.status, 200);
    assert_eq!(first_reply.body_text()?, r#"{"id":"call"}"#);
    let without = json!({"model":"tool","messages":[{"role":"user","content":"go"}]}).to_string();
    let missing = reply(address, "POST", "/v1/chat/completions", without.as_bytes()).await?;
    assert_eq!(missing.status, 404);
    let with_tool = json!({"model":"tool","messages":[{"role":"user","content":"go"},{"role":"tool","content":"test result: ok. 1 passed"}]}).to_string();
    let final_reply = reply(
        address,
        "POST",
        "/v1/chat/completions",
        with_tool.as_bytes(),
    )
    .await?;
    assert_eq!(final_reply.status, 200);
    assert_eq!(final_reply.body_text()?, r#"{"id":"final"}"#);
    Ok(())
}

#[tokio::test]
async fn zero_times_is_rejected_at_load() {
    let error = Fixtures::from_jsonl(
        r#"{"match":{"model":"bad"},"times":0,"response":{"kind":"completion","completion":{}}}"#,
    );
    assert!(error.is_err());
}
