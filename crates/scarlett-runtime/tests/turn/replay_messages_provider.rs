use std::collections::BTreeMap;
use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use scarlett_runtime::turn::messages_provider::HttpMessagesProvider;
use scarlett_runtime::turn::provider::{AsyncProvider, Provider, ProviderReply, WireRequest};
use scarlett_runtime::turn::turn_loop::{drive_turn, outcome_json, Unrestricted};
use scarlett_runtime::turn::turn_registry::Registry;
use scarlett_runtime::turn::turn_wire::ModelConfig;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/messages_http.json");

struct AsyncMessagesProvider(String);

impl AsyncProvider for AsyncMessagesProvider {
    async fn send(
        &self,
        request: &WireRequest,
    ) -> Result<ProviderReply, scarlett_runtime::turn::FactoryError> {
        let origin = self.0.clone();
        let request = request.clone();
        tokio::task::spawn_blocking(move || HttpMessagesProvider::new(&origin).send(&request))
            .await
            .map_err(|error| scarlett_runtime::turn::FactoryError::new(error.to_string()))?
    }
}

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

async fn replay_case(case: &Value) -> TestResult {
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
    let provider = AsyncMessagesProvider(format!("http://127.0.0.1:{port}"));
    let tools = Registry::new(Vec::new())?.for_turn(None)?;
    let result = drive_turn(
        &provider,
        &Unrestricted,
        &Unrestricted,
        &config(),
        "hi",
        &tools,
    )
    .await;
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
        let got = actual.get(key).cloned().unwrap_or(Value::Null);
        check(&format!("{name} outcome.{key}"), &got, value)?;
    }
    Ok(())
}

#[tokio::test]
async fn replays_every_captured_case() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["cases"].as_array().ok_or("cases")?;
    if cases.is_empty() {
        return Err("fixture has no cases".into());
    }
    for case in cases {
        replay_case(case).await?;
    }
    Ok(())
}
