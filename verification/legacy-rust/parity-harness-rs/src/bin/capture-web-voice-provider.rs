use std::collections::{BTreeMap, VecDeque};
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use scarlett_core::contracts::provider_error::{ProviderFailureKind, classify_provider_error};
use regex::Regex;
use serde_json::{Map, Value, json};

const DEFAULT_PORT: u16 = 4134;
const AUDIO_BYTES: [u8; 12] = [1; 12];
const BOUNDARY: &str = "----scarlett-parity-voice-boundary";

#[derive(Clone)]
struct MockReply {
    status: u16,
    body: String,
    content_type: String,
}

impl MockReply {
    fn json(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            content_type: "application/json".to_owned(),
        }
    }

    fn typed(status: u16, body: impl Into<String>, content_type: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            content_type: content_type.into(),
        }
    }
}

enum ScenarioKind {
    Mint,
    Transcribe {
        provider: &'static str,
        model: &'static str,
        mime_type: &'static str,
    },
}

struct Scenario {
    name: &'static str,
    kind: ScenarioKind,
    replies: Vec<MockReply>,
}

fn default_transcribe_reply() -> Vec<MockReply> {
    vec![MockReply::json(
        200,
        json!({ "text": "  hello  " }).to_string(),
    )]
}

fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            name: "mint_ok",
            kind: ScenarioKind::Mint,
            replies: vec![MockReply::json(
                200,
                json!({
                    "client_secret": {
                        "value": "cs_abc",
                        "expires_at": "2030-01-02T03:04:05Z"
                    }
                })
                .to_string(),
            )],
        },
        Scenario {
            name: "mint_rejected_key",
            kind: ScenarioKind::Mint,
            replies: vec![MockReply::json(
                401,
                json!({ "message": "Unauthorized" }).to_string(),
            )],
        },
        Scenario {
            name: "mint_quota",
            kind: ScenarioKind::Mint,
            replies: vec![MockReply::json(
                402,
                json!({ "message": "Insufficient credits" }).to_string(),
            )],
        },
        Scenario {
            name: "mint_rate_limited",
            kind: ScenarioKind::Mint,
            replies: vec![MockReply::json(429, "too many requests")],
        },
        Scenario {
            name: "mint_server_error",
            kind: ScenarioKind::Mint,
            replies: vec![MockReply::json(500, "boom")],
        },
        Scenario {
            name: "mint_no_secret",
            kind: ScenarioKind::Mint,
            replies: vec![MockReply::json(200, json!({ "ok": true }).to_string())],
        },
        Scenario {
            name: "mint_empty_secret",
            kind: ScenarioKind::Mint,
            replies: vec![MockReply::json(
                200,
                json!({
                    "client_secret": {
                        "value": "",
                        "expires_at": "2030-01-02T03:04:05Z"
                    }
                })
                .to_string(),
            )],
        },
        Scenario {
            name: "mint_not_json",
            kind: ScenarioKind::Mint,
            replies: vec![MockReply::typed(200, "<html></html>", "text/html")],
        },
        Scenario {
            name: "mint_disabled",
            kind: ScenarioKind::Mint,
            replies: vec![MockReply::json(
                403,
                json!({
                    "message": "Realtime transcription is disabled for this organization."
                })
                .to_string(),
            )],
        },
        Scenario {
            name: "mint_access_denied_wording",
            kind: ScenarioKind::Mint,
            replies: vec![MockReply::json(
                400,
                json!({ "message": "Access denied" }).to_string(),
            )],
        },
        Scenario {
            name: "openai_ok",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm;codecs=opus",
            },
            replies: default_transcribe_reply(),
        },
        Scenario {
            name: "openai_rejected_key",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                401,
                json!({
                    "error": {
                        "message": "Incorrect API key provided",
                        "type": "invalid_request_error",
                        "code": "invalid_api_key"
                    }
                })
                .to_string(),
            )],
        },
        Scenario {
            name: "openai_server_error",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                500,
                json!({ "error": { "message": "internal server error" } }).to_string(),
            )],
        },
        Scenario {
            name: "openai_no_body",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(503, "")],
        },
        Scenario {
            name: "openai_rate_limited",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                429,
                json!({
                    "error": {
                        "message": "Rate limit reached",
                        "type": "rate_limit_error"
                    }
                })
                .to_string(),
            )],
        },
        Scenario {
            name: "openai_quota",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                429,
                json!({
                    "error": {
                        "message": "You exceeded your current quota",
                        "type": "insufficient_quota"
                    }
                })
                .to_string(),
            )],
        },
        Scenario {
            name: "openai_timeout",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(408, "request timeout")],
        },
        Scenario {
            name: "openai_bad_request",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                400,
                json!({
                    "error": {
                        "message": "Invalid file",
                        "type": "invalid_request_error"
                    }
                })
                .to_string(),
            )],
        },
        Scenario {
            name: "openai_unreadable_json",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(200, "not json")],
        },
        Scenario {
            name: "openai_plain_text",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::typed(200, "hello there", "text/plain")],
        },
        Scenario {
            name: "openai_empty_object",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(200, "{}")],
        },
        Scenario {
            name: "openai_null_body",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(200, "null")],
        },
        Scenario {
            name: "openai_object_text",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                200,
                json!({ "text": { "nested": true } }).to_string(),
            )],
        },
        Scenario {
            name: "openai_retry_then_ok",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![
                MockReply::json(500, "boom"),
                MockReply::json(200, json!({ "text": "second" }).to_string()),
            ],
        },
        Scenario {
            name: "openai_not_found",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                404,
                json!({
                    "error": {
                        "message": "model not found",
                        "type": "invalid_request_error",
                        "code": "model_not_found"
                    }
                })
                .to_string(),
            )],
        },
        Scenario {
            name: "openai_forbidden",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                403,
                json!({ "error": { "message": "no access" } }).to_string(),
            )],
        },
        Scenario {
            name: "openai_conflict",
            kind: ScenarioKind::Transcribe {
                provider: "openai",
                model: "whisper-1",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(409, "conflict")],
        },
        Scenario {
            name: "groq_ok",
            kind: ScenarioKind::Transcribe {
                provider: "groq",
                model: "whisper-large-v3",
                mime_type: "audio/webm",
            },
            replies: default_transcribe_reply(),
        },
        Scenario {
            name: "deepgram_ok",
            kind: ScenarioKind::Transcribe {
                provider: "deepgram",
                model: "nova-3",
                mime_type: "audio/webm",
            },
            replies: default_transcribe_reply(),
        },
        Scenario {
            name: "deepgram_rejected_key",
            kind: ScenarioKind::Transcribe {
                provider: "deepgram",
                model: "nova-3",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                401,
                json!({
                    "err_code": "INVALID_AUTHORIZATION",
                    "message": "Invalid authorization"
                })
                .to_string(),
            )],
        },
        Scenario {
            name: "mistral_ok",
            kind: ScenarioKind::Transcribe {
                provider: "mistral",
                model: "voxtral-mini-latest",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                200,
                json!({
                    "model": "voxtral-mini-latest",
                    "usage": {},
                    "text": "  hello  "
                })
                .to_string(),
            )],
        },
        Scenario {
            name: "mistral_rejected_key",
            kind: ScenarioKind::Transcribe {
                provider: "mistral",
                model: "voxtral-mini-latest",
                mime_type: "audio/webm",
            },
            replies: vec![MockReply::json(
                401,
                json!({ "message": "Unauthorized", "type": "unauthorized" }).to_string(),
            )],
        },
    ]
}

fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDCu32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    format!(
        "{:08x}{:08x}{:08x}{:08x}{:08x}",
        h[0], h[1], h[2], h[3], h[4]
    )
}

fn parts_of(content_type: &str, body: &[u8]) -> Result<Vec<Value>> {
    let boundary_re = Regex::new(r#"(?i)boundary=(?:"([^"]+)"|([^;]+))"#)?;
    let boundary = boundary_re.captures(content_type).and_then(|caps| {
        caps.get(1)
            .or_else(|| caps.get(2))
            .map(|m| m.as_str().trim().to_owned())
    });
    let Some(boundary) = boundary else {
        return Ok(vec![json!({
            "raw": true,
            "length": body.len(),
            "sha1": sha1_hex(body),
        })]);
    };
    let latin1: String = body.iter().map(|&b| char::from(b)).collect();
    let delimiter = format!("--{boundary}");
    let pieces: Vec<&str> = latin1.split(&delimiter).collect();
    if pieces.len() < 3 {
        return Ok(Vec::new());
    }
    let name_re = Regex::new(r#"name="([^"]*)""#)?;
    let filename_re = Regex::new(r#"filename="([^"]*)""#)?;
    let part_type_re = Regex::new(r"(?i)content-type:\s*([^\r\n]+)")?;
    let mut parts = Vec::new();
    for piece in &pieces[1..pieces.len() - 1] {
        let Some((head, rest)) = piece.split_once("\r\n\r\n") else {
            continue;
        };
        let trimmed = rest.strip_suffix("\r\n").unwrap_or(rest);
        let value_bytes: Vec<u8> = trimmed.chars().map(|ch| ch as u8).collect();
        let name = name_re
            .captures(head)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_owned());
        let filename = filename_re
            .captures(head)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_owned());
        let part_type = part_type_re
            .captures(head)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim().to_owned());
        if let Some(filename) = filename {
            parts.push(json!({
                "name": name,
                "filename": filename,
                "type": part_type,
                "length": value_bytes.len(),
                "sha1": sha1_hex(&value_bytes),
            }));
        } else {
            parts.push(json!({
                "name": name,
                "value": String::from_utf8_lossy(&value_bytes),
            }));
        }
    }
    Ok(parts)
}

struct ServerState {
    seen: Vec<Value>,
    replies: VecDeque<MockReply>,
}

struct MockServer {
    port: u16,
    state: Arc<Mutex<ServerState>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start(port: u16) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .with_context(|| format!("bind voice mock server on 127.0.0.1:{port}"))?;
        let bound_port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let state = Arc::new(Mutex::new(ServerState {
            seen: Vec::new(),
            replies: VecDeque::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !thread_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_connection(stream, &thread_state);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            port: bound_port,
            state,
            stop,
            handle: Some(handle),
        })
    }

    fn reset(&self, replies: Vec<MockReply>) -> Result<()> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("lock poisoned"))?;
        guard.seen.clear();
        guard.replies = replies.into();
        Ok(())
    }

    fn take_seen(&self) -> Result<Vec<Value>> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| anyhow::anyhow!("lock poisoned"))?;
        Ok(std::mem::take(&mut guard.seen))
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(mut stream: TcpStream, state: &Arc<Mutex<ServerState>>) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut line_parts = request_line.split_whitespace();
    let method = line_parts.next().unwrap_or("").to_owned();
    let raw_target = line_parts.next().unwrap_or("/");
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_owned(), format!("?{q}")),
        None => (raw_target.to_owned(), String::new()),
    };
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body)?;
    }
    let full_type = headers.get("content-type").cloned().unwrap_or_default();
    let short_type = full_type.split(';').next().unwrap_or("").to_owned();
    let json_body = if full_type.starts_with("application/json") {
        Value::String(String::from_utf8_lossy(&body).into_owned())
    } else {
        Value::Null
    };
    let mut record = Map::new();
    record.insert("method".to_owned(), Value::String(method));
    record.insert(
        "host".to_owned(),
        headers
            .get("x-original-host")
            .map(|v| Value::String(v.clone()))
            .unwrap_or(Value::Null),
    );
    record.insert("path".to_owned(), Value::String(path));
    record.insert("query".to_owned(), Value::String(query));
    record.insert(
        "authorization".to_owned(),
        headers
            .get("authorization")
            .map(|v| Value::String(v.clone()))
            .unwrap_or(Value::Null),
    );
    record.insert(
        "userAgent".to_owned(),
        headers
            .get("user-agent")
            .map(|v| Value::String(v.clone()))
            .unwrap_or(Value::Null),
    );
    record.insert("contentType".to_owned(), Value::String(short_type));
    record.insert("json".to_owned(), json_body);
    if full_type.starts_with("multipart/") || full_type.is_empty() {
        record.insert(
            "parts".to_owned(),
            Value::Array(parts_of(&full_type, &body)?),
        );
    }

    let reply = {
        let mut guard = state.lock().map_err(|_| anyhow::anyhow!("lock poisoned"))?;
        guard.seen.push(Value::Object(record));
        if guard.replies.len() > 1 {
            guard
                .replies
                .pop_front()
                .unwrap_or_else(|| MockReply::json(200, ""))
        } else {
            guard
                .replies
                .front()
                .cloned()
                .unwrap_or_else(|| MockReply::json(200, ""))
        }
    };
    let response_head = format!(
        "HTTP/1.1 {} OK\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        reply.status,
        reply.content_type,
        reply.body.len()
    );
    stream.write_all(response_head.as_bytes())?;
    stream.write_all(reply.body.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn post_mock(
    port: u16,
    method: &str,
    original_host: &str,
    path_and_query: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<(u16, String, String)> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut req = format!(
        "{method} {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Original-Host: {original_host}\r\nConnection: close\r\n"
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() || method == "POST" {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line)?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .context("missing mock response status")?
        .parse()?;
    let mut resp_headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            resp_headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let mut raw = Vec::new();
    reader.read_to_end(&mut raw)?;
    let content_type = resp_headers
        .get("content-type")
        .cloned()
        .unwrap_or_default();
    Ok((
        status,
        content_type,
        String::from_utf8_lossy(&raw).into_owned(),
    ))
}

fn failure_reason(error_obj: &Value) -> &'static str {
    match classify_provider_error(error_obj) {
        ProviderFailureKind::Auth => "the speech-to-text provider rejected the API key",
        ProviderFailureKind::Quota => "the speech-to-text provider account is out of credit",
        ProviderFailureKind::RateLimited => {
            "the speech-to-text provider is rate limiting requests, try again shortly"
        }
        ProviderFailureKind::Timeout => "speech-to-text timed out",
        ProviderFailureKind::Unavailable => {
            "the speech-to-text provider is unavailable, try again shortly"
        }
        _ => "the speech-to-text provider returned an error",
    }
}

fn key_cannot_transcribe(error_obj: &Value) -> bool {
    let is_realtime_401 = error_obj
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(|name| name == "RealtimeSessionError")
        && error_obj
            .get("statusCode")
            .and_then(Value::as_u64)
            .is_some_and(|code| code == 401);
    is_realtime_401 || classify_provider_error(error_obj) == ProviderFailureKind::Quota
}

fn error_outcome(name: &str, fields: Value) -> Value {
    let mut probe = fields.clone();
    if let Some(obj) = probe.as_object_mut() {
        obj.entry("name".to_owned())
            .or_insert_with(|| Value::String(name.to_owned()));
    }
    json!({
        "error": {
            "name": name,
            "fields": fields,
        },
        "reason": failure_reason(&probe),
        "keyCannotTranscribe": key_cannot_transcribe(&probe),
    })
}

fn audio_filetype(mime_type: &str) -> &'static str {
    let base = mime_type.split(';').next().unwrap_or("").trim();
    match base {
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/ogg" => "ogg",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/flac" => "flac",
        _ => "webm",
    }
}

fn build_openai_multipart(model: &str, filetype: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{model}\r\n\
             --{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.{filetype}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(&AUDIO_BYTES);
    out.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    out
}

fn run_mint(port: u16) -> Result<Value> {
    let model = "voxtral-mini-transcribe-realtime-3";
    let payload = json!({ "purpose": "realtime", "model": model }).to_string();
    let (status, _ct, body) = post_mock(
        port,
        "POST",
        "api.mistral.ai",
        "/v1/client/sessions",
        &[
            ("Authorization", "Bearer synthetic-key"),
            ("Content-Type", "application/json"),
            ("User-Agent", "node"),
        ],
        payload.as_bytes(),
    )?;
    if !(200..300).contains(&status) {
        return Ok(error_outcome(
            "RealtimeSessionError",
            json!({
                "message": format!("Realtime session request failed ({status})"),
                "statusCode": status,
                "responseBody": body,
                "name": "RealtimeSessionError",
            }),
        ));
    }
    let parsed = serde_json::from_str::<Value>(&body).ok();
    let secret = parsed
        .as_ref()
        .and_then(|v| v.get("client_secret"))
        .and_then(Value::as_object);
    let token = secret
        .and_then(|s| s.get("value"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let expires_at = secret
        .and_then(|s| s.get("expires_at"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let (Some(token), Some(expires_at)) = (token, expires_at) {
        Ok(json!({
            "ok": {
                "url": format!("wss://api.mistral.ai/v1/audio/transcriptions/realtime?model={model}"),
                "token": token,
                "expiresAt": expires_at,
            }
        }))
    } else {
        Ok(error_outcome(
            "Error",
            json!({
                "message": "Mistral returned a realtime session without a client secret."
            }),
        ))
    }
}

fn run_openai_like(
    port: u16,
    host: &str,
    path: &str,
    model: &str,
    mime_type: &str,
) -> Result<Value> {
    let filetype = audio_filetype(mime_type);
    let body_bytes = build_openai_multipart(model, filetype);
    let content_type = format!("multipart/form-data; boundary={BOUNDARY}");
    let mut remaining = 1u8;
    loop {
        let (status, ct, body) = post_mock(
            port,
            "POST",
            host,
            path,
            &[
                ("Authorization", "Bearer synthetic-key"),
                ("Content-Type", &content_type),
                ("User-Agent", "OpenAI/JS 6.49.0"),
            ],
            &body_bytes,
        )?;
        if status >= 400 {
            let should_retry = matches!(status, 408 | 409 | 429) || status >= 500;
            if should_retry && remaining > 0 {
                remaining -= 1;
                continue;
            }
            let parsed = serde_json::from_str::<Value>(&body).ok();
            let err_obj = parsed
                .as_ref()
                .and_then(|v| v.get("error"))
                .filter(|v| !v.is_null())
                .cloned();
            let message_detail = err_obj
                .as_ref()
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    if body.is_empty() {
                        None
                    } else {
                        Some(body.clone())
                    }
                });
            let full_message = match message_detail {
                Some(detail) => format!("{status} {detail}"),
                None => format!("{status} status code (no body)"),
            };
            let mut fields = Map::new();
            fields.insert("message".to_owned(), Value::String(full_message));
            fields.insert("status".to_owned(), json!(status));
            fields.insert("requestID".to_owned(), Value::Null);
            if let Some(err) = err_obj {
                if let Some(code) = err.get("code").filter(|v| !v.is_null()) {
                    fields.insert("code".to_owned(), code.clone());
                }
                if let Some(kind) = err.get("type").filter(|v| !v.is_null()) {
                    fields.insert("type".to_owned(), kind.clone());
                }
                fields.insert("error".to_owned(), err);
            }
            return Ok(error_outcome("Error", Value::Object(fields)));
        }
        if !ct.to_ascii_lowercase().starts_with("application/json") {
            return Ok(error_outcome(
                "TypeError",
                json!({ "message": "Cannot read properties of undefined (reading 'transcript')" }),
            ));
        }
        let parsed = match serde_json::from_str::<Value>(&body) {
            Ok(v) => v,
            Err(_) => {
                return Ok(error_outcome(
                    "SyntaxError",
                    json!({ "message": format!("Unexpected token in JSON: {body}") }),
                ));
            }
        };
        if parsed.is_null() {
            return Ok(error_outcome(
                "TypeError",
                json!({ "message": "Cannot read properties of null (reading 'text')" }),
            ));
        }
        if let Some(text_val) = parsed.get("text") {
            let text = text_val
                .as_str()
                .map(|s| s.trim().to_owned())
                .unwrap_or_default();
            return Ok(json!({ "ok": { "text": text } }));
        }
        return Ok(error_outcome(
            "TypeError",
            json!({ "message": "Cannot read properties of undefined (reading 'transcript')" }),
        ));
    }
}

fn run_deepgram(port: u16, model: &str) -> Result<Value> {
    let (status, _ct, body) = post_mock(
        port,
        "POST",
        "api.deepgram.com",
        &format!("/v1/listen?model={model}"),
        &[
            ("Authorization", "Token synthetic-key"),
            ("Content-Type", "deepgram/audio+video"),
            ("User-Agent", "@deepgram/sdk/3.13.0"),
        ],
        &AUDIO_BYTES,
    )?;
    if !(200..300).contains(&status) {
        let parsed = serde_json::from_str::<Value>(&body).ok();
        let message = parsed
            .as_ref()
            .and_then(|v| {
                ["msg", "message", "error"]
                    .into_iter()
                    .find_map(|k| v.get(k).and_then(Value::as_str))
            })
            .map(str::to_owned)
            .unwrap_or_else(|| body.clone());
        return Ok(error_outcome(
            "DeepgramApiError",
            json!({
                "message": message,
                "__dgError": true,
                "name": "DeepgramApiError",
                "status": status,
            }),
        ));
    }
    let transcript = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| {
            v["results"]["channels"][0]["alternatives"][0]["transcript"]
                .as_str()
                .map(|s| s.trim().to_owned())
        })
        .unwrap_or_default();
    Ok(json!({ "ok": { "text": transcript } }))
}

fn run_mistral(port: u16, model: &str, mime_type: &str) -> Result<Value> {
    let filetype = audio_filetype(mime_type);
    let body_bytes = build_openai_multipart(model, filetype);
    let content_type = format!("multipart/form-data; boundary={BOUNDARY}");
    let (status, resp_ct, body) = post_mock(
        port,
        "POST",
        "api.mistral.ai",
        "/v1/audio/transcriptions",
        &[
            ("Authorization", "Bearer synthetic-key"),
            ("Content-Type", &content_type),
            ("User-Agent", "mistral-client-typescript/2.7.0"),
        ],
        &body_bytes,
    )?;
    if !(200..300).contains(&status) {
        return Ok(error_outcome(
            "SDKError",
            json!({
                "message": format!("API error occurred: Status {status}. Body: {body}"),
                "statusCode": status,
                "body": body,
                "contentType": resp_ct,
                "name": "SDKError",
            }),
        ));
    }
    let parsed = serde_json::from_str::<Value>(&body).ok();
    let valid = parsed.as_ref().and_then(|v| {
        (v["model"].is_string() && v["language"].is_string())
            .then(|| v["text"].as_str().map(|s| s.trim().to_owned()))
            .flatten()
    });
    if let Some(text) = valid {
        Ok(json!({ "ok": { "text": text } }))
    } else {
        Ok(error_outcome(
            "ResponseValidationError",
            json!({
                "message": "Response validation failed",
                "statusCode": status,
                "body": body,
                "contentType": resp_ct,
                "name": "ResponseValidationError",
                "rawValue": parsed.unwrap_or(Value::Null),
                "rawMessage": "Response validation failed",
                "cause": { "name": "ZodError" },
            }),
        ))
    }
}

fn run() -> Result<()> {
    let mut port = DEFAULT_PORT;
    let mut check_path: Option<PathBuf> = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .context("missing value for --port")?
                    .parse()
                    .context("invalid --port")?;
            }
            "--check" => {
                check_path = Some(PathBuf::from(
                    args.next().context("missing value for --check")?,
                ));
            }
            other => bail!("unknown argument: {other}"),
        }
    }

    let server = MockServer::start(port)?;
    let mut rows = Vec::new();
    for scenario in scenarios() {
        server.reset(scenario.replies)?;
        let outcome = match scenario.kind {
            ScenarioKind::Mint => run_mint(server.port)?,
            ScenarioKind::Transcribe {
                provider: "openai",
                model,
                mime_type,
            } => run_openai_like(
                server.port,
                "api.openai.com",
                "/v1/audio/transcriptions",
                model,
                mime_type,
            )?,
            ScenarioKind::Transcribe {
                provider: "groq",
                model,
                mime_type,
            } => run_openai_like(
                server.port,
                "api.groq.com",
                "/openai/v1/audio/transcriptions",
                model,
                mime_type,
            )?,
            ScenarioKind::Transcribe {
                provider: "deepgram",
                model,
                ..
            } => run_deepgram(server.port, model)?,
            ScenarioKind::Transcribe {
                provider: "mistral",
                model,
                mime_type,
            } => run_mistral(server.port, model, mime_type)?,
            ScenarioKind::Transcribe { provider, .. } => {
                bail!("unsupported provider: {provider}")
            }
        };
        let requests = server.take_seen()?;
        rows.push(json!({
            "name": scenario.name,
            "requests": requests,
            "outcome": outcome,
        }));
    }

    if let Some(fixture_path) = check_path {
        let expected: Vec<Value> = serde_json::from_str(
            &fs::read_to_string(&fixture_path)
                .with_context(|| format!("read {}", fixture_path.display()))?,
        )?;
        ensure!(
            expected.len() == rows.len(),
            "scenario count mismatch: expected {}, got {}",
            expected.len(),
            rows.len()
        );
        for (want, got) in expected.iter().zip(rows.iter()) {
            ensure!(
                want["name"] == got["name"],
                "scenario order mismatch: expected {}, got {}",
                want["name"],
                got["name"]
            );
            ensure!(
                want["outcome"]["reason"] == got["outcome"]["reason"]
                    && want["outcome"]["keyCannotTranscribe"]
                        == got["outcome"]["keyCannotTranscribe"]
                    && want["outcome"]["ok"] == got["outcome"]["ok"],
                "outcome mismatch for {}: want {}, got {}",
                want["name"],
                want["outcome"],
                got["outcome"]
            );
        }
        return Ok(());
    }

    print!("{}", serde_json::to_string(&rows)?);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
