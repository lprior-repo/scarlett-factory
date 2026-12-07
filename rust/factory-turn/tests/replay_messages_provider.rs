//! Replays `fixtures/messages_http.json` through `HttpMessagesProvider` and
//! `run_turn` over a real loopback socket. A stub server answers each captured
//! case's script in order, with its scripted status, headers and JSON body. The
//! requests the adapter sends must equal the captured wire requests (path,
//! headers without transport-volatile ones, and body), and the turn outcome must
//! match every captured outcome field the turn reports.

use std::collections::BTreeMap;
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use factory_turn::messages_provider::HttpMessagesProvider;
use factory_turn::turn_loop::{outcome_json, run_turn};
use factory_turn::turn_tools::ToolSet;
use factory_turn::turn_wire::ModelConfig;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/messages_http.json");
const VOLATILE: [&str; 8] = [
    "host",
    "connection",
    "content-length",
    "accept-encoding",
    "user-agent",
    "accept",
    "accept-language",
    "sec-fetch-mode",
];

/// One scripted answer.
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

fn reply_from(step: &Value) -> Result<Reply, Box<dyn Error>> {
    let status = u16::try_from(step["status"].as_u64().ok_or("status")?)?;
    let headers = step["headers"]
        .as_object()
        .map(|map| {
            map.iter()
                .map(|(name, value)| (name.clone(), value.as_str().unwrap_or_default().to_owned()))
                .collect()
        })
        .unwrap_or_default();
    Ok(Reply {
        status,
        headers,
        body: step["body"].to_string(),
    })
}

/// Answers connections in order. Like the capture stub, a request past the end
/// of the script gets the last step again. Once `stop` is set, the server
/// drains connections already waiting and stops, so an extra request is recorded.
fn serve(
    listener: TcpListener,
    replies: Vec<Reply>,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<Result<Vec<Value>, std::io::Error>> {
    thread::spawn(move || {
        let mut seen = Vec::new();
        listener.set_nonblocking(true)?;
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false)?;
                    let step = &replies[seen.len().min(replies.len() - 1)];
                    seen.push(answer(stream, step)?);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(seen)
    })
}

/// Reads one request and writes `reply`, returning what the stub saw.
fn answer(stream: TcpStream, reply: &Reply) -> Result<Value, std::io::Error> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let path = request_line
        .split(' ')
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    let mut headers = BTreeMap::new();
    let mut length = 0_usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_owned();
            if name == "content-length" {
                length = value.parse().unwrap_or(0);
            }
            if !VOLATILE.contains(&name.as_str()) {
                headers.insert(name, value);
            }
        }
    }
    let mut raw = vec![0_u8; length];
    reader.read_exact(&mut raw)?;
    let body: Value = serde_json::from_slice(&raw).map_err(std::io::Error::other)?;
    let mut stream = reader.into_inner();
    let extra: String = reply
        .headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}\r\n"))
        .collect();
    write!(
        stream,
        "HTTP/1.1 {} {}\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{}",
        reply.status,
        reason(reply.status),
        reply.body.len(),
        reply.body
    )?;
    Ok(json!({"path": path, "headers": headers, "body": body}))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        401 => "Unauthorized",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

fn config() -> ModelConfig {
    ModelConfig {
        model: "claude-test".to_owned(),
        max_tokens: 128_000,
        instructions: Some("Be brief.".to_owned()),
        api_key: Some("test-key".to_owned()),
    }
}

fn check(label: &str, actual: &Value, expected: &Value) -> TestResult {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{label}: expected {expected}, got {actual}").into())
    }
}

fn replay_case(case: &Value) -> TestResult {
    let name = case["name"].as_str().ok_or("name")?;
    let replies = case["script"]
        .as_array()
        .ok_or("script")?
        .iter()
        .map(reply_from)
        .collect::<Result<Vec<_>, _>>()?;
    if replies.is_empty() {
        return Err(format!("{name}: empty script").into());
    }
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let stop = Arc::new(AtomicBool::new(false));
    let server = serve(listener, replies, Arc::clone(&stop));
    let provider = HttpMessagesProvider::new(&format!("http://127.0.0.1:{port}"));
    let result = run_turn(&provider, &config(), "hi", &ToolSet::new(Vec::new()));
    stop.store(true, Ordering::SeqCst);
    let seen = server.join().map_err(|_| "stub server panicked")??;

    check(
        &format!("{name} wire requests"),
        &Value::Array(seen),
        &case["requests"],
    )?;
    let actual = outcome_json(&result)?;
    let expected = case["outcome"].as_object().ok_or("outcome")?;
    for (key, value) in expected {
        // The turn outcome does not carry `responseBody` or `isRetryable` (not ported; see MAP.md).
        if key == "responseBody" || key == "isRetryable" {
            continue;
        }
        let got = actual.get(key).cloned().unwrap_or(Value::Null);
        check(&format!("{name} outcome.{key}"), &got, value)?;
    }
    Ok(())
}

#[test]
fn replays_every_captured_case() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases")?;
    if cases.is_empty() {
        return Err("fixture has no cases".into());
    }
    for case in cases {
        replay_case(case)?;
    }
    Ok(())
}
