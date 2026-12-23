use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use serde_json::{Map, Value, json};

const DEFAULT_BASE: &str = "http://127.0.0.1:4127";
const SESSIONS: &str = "/api/agent-controller/code/sessions";
const DB_PORT: u16 = 54339;
const DB_NAME: &str = "scarlett_rust_parity";
const ENCRYPTION_KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

struct HttpEndpoint {
    host: String,
    port: u16,
    origin: String,
}

impl HttpEndpoint {
    fn parse(base: &str) -> Result<Self> {
        let trimmed = base.trim_end_matches('/');
        let rest = trimmed
            .strip_prefix("http://")
            .with_context(|| format!("unsupported base url: {base}"))?;
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) => (host.to_owned(), port.parse::<u16>()?),
            None => (rest.to_owned(), 80),
        };
        Ok(Self {
            host,
            port,
            origin: trimmed.to_owned(),
        })
    }

    fn connect(&self, timeout: Duration) -> Result<TcpStream> {
        let addr = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .with_context(|| format!("resolve {}:{}", self.host, self.port))?
            .next()
            .context("no resolved address")?;
        let stream = TcpStream::connect_timeout(&addr, timeout)
            .with_context(|| format!("connect {}:{}", self.host, self.port))?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        Ok(stream)
    }
}

struct HttpHead {
    status: u16,
    headers: BTreeMap<String, String>,
}

fn read_http_head(reader: &mut BufReader<TcpStream>) -> Result<HttpHead> {
    let mut status_line = String::new();
    let count = reader.read_line(&mut status_line)?;
    ensure!(count > 0, "empty http response");
    let mut parts = status_line.split_whitespace();
    let _version = parts.next().context("missing http version")?;
    let status: u16 = parts
        .next()
        .context("missing http status")?
        .parse()
        .context("invalid http status")?;
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    Ok(HttpHead { status, headers })
}

fn is_chunked(headers: &BTreeMap<String, String>) -> bool {
    headers
        .get("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
}

fn read_chunked_all(reader: &mut BufReader<TcpStream>) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        let read = reader.read_line(&mut size_line)?;
        if read == 0 {
            break;
        }
        let hex = size_line.trim().split(';').next().unwrap_or("").trim();
        let size =
            usize::from_str_radix(hex, 16).with_context(|| format!("invalid chunk size: {hex}"))?;
        if size == 0 {
            let mut trailer = String::new();
            while reader.read_line(&mut trailer)? > 0 {
                if trailer == "\r\n" || trailer == "\n" {
                    break;
                }
                trailer.clear();
            }
            break;
        }
        let mut chunk = vec![0u8; size];
        reader.read_exact(&mut chunk)?;
        out.extend_from_slice(&chunk);
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf)?;
    }
    Ok(out)
}

fn read_body_all(
    reader: &mut BufReader<TcpStream>,
    headers: &BTreeMap<String, String>,
) -> Result<Vec<u8>> {
    if is_chunked(headers) {
        return read_chunked_all(reader);
    }
    if let Some(len) = headers.get("content-length") {
        let length: usize = len.parse().context("invalid content-length")?;
        let mut buf = vec![0u8; length];
        reader.read_exact(&mut buf)?;
        return Ok(buf);
    }
    let mut buf = Vec::new();
    reader.read_to_end(&mut buf)?;
    Ok(buf)
}

struct BodyChunkReader {
    reader: BufReader<TcpStream>,
    chunked: bool,
    remaining_in_chunk: usize,
    eof: bool,
}

impl BodyChunkReader {
    fn new(reader: BufReader<TcpStream>, headers: &BTreeMap<String, String>) -> Self {
        Self {
            reader,
            chunked: is_chunked(headers),
            remaining_in_chunk: 0,
            eof: false,
        }
    }

    fn read_more(&mut self) -> Result<Option<String>> {
        if self.eof {
            return Ok(None);
        }
        if !self.chunked {
            let mut buf = [0u8; 4096];
            let n = self.reader.read(&mut buf)?;
            if n == 0 {
                self.eof = true;
                return Ok(None);
            }
            return Ok(Some(String::from_utf8_lossy(&buf[..n]).into_owned()));
        }
        if self.remaining_in_chunk == 0 {
            let mut size_line = String::new();
            let read = self.reader.read_line(&mut size_line)?;
            if read == 0 {
                self.eof = true;
                return Ok(None);
            }
            let hex = size_line.trim().split(';').next().unwrap_or("").trim();
            let size = usize::from_str_radix(hex, 16)
                .with_context(|| format!("invalid sse chunk size: {hex}"))?;
            if size == 0 {
                let mut trailer = String::new();
                while self.reader.read_line(&mut trailer)? > 0 {
                    if trailer == "\r\n" || trailer == "\n" {
                        break;
                    }
                    trailer.clear();
                }
                self.eof = true;
                return Ok(None);
            }
            self.remaining_in_chunk = size;
        }
        let to_read = self.remaining_in_chunk.min(4096);
        let mut buf = vec![0u8; to_read];
        self.reader.read_exact(&mut buf)?;
        self.remaining_in_chunk -= to_read;
        if self.remaining_in_chunk == 0 {
            let mut crlf = [0u8; 2];
            self.reader.read_exact(&mut crlf)?;
        }
        Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
    }
}

fn send_request(
    endpoint: &HttpEndpoint,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<BufReader<TcpStream>> {
    let mut stream = endpoint.connect(timeout)?;
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n",
        endpoint.host, endpoint.port
    );
    for (name, value) in headers {
        req.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(bytes) = body {
        req.push_str(&format!("Content-Length: {}\r\n", bytes.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes())?;
    if let Some(bytes) = body {
        stream.write_all(bytes)?;
    }
    stream.flush()?;
    Ok(BufReader::new(stream))
}

fn record_projected(
    endpoint: &HttpEndpoint,
    rows: &mut Vec<Value>,
    name: &str,
    path: &str,
    body: Option<Value>,
    project: impl FnOnce(Value) -> Value,
) -> Result<()> {
    let timeout = Duration::from_secs(5);
    let mut reader = match body {
        None => send_request(endpoint, "GET", path, &[], None, timeout)?,
        Some(payload) => {
            let encoded = serde_json::to_vec(&payload)?;
            send_request(
                endpoint,
                "POST",
                path,
                &[
                    ("Content-Type", "application/json"),
                    ("Origin", endpoint.origin.as_str()),
                ],
                Some(&encoded),
                timeout,
            )?
        }
    };
    let head = read_http_head(&mut reader)?;
    let raw = read_body_all(&mut reader, &head.headers)?;
    let text = String::from_utf8(raw).context("response body is not utf-8")?;
    let is_json = head
        .headers
        .get("content-type")
        .is_some_and(|ct| ct.starts_with("application/json"));
    let parsed = if is_json {
        serde_json::from_str::<Value>(&text)
            .with_context(|| format!("{name}: invalid json response"))?
    } else {
        Value::String(text)
    };
    rows.push(json!({
        "name": name,
        "status": head.status,
        "body": project(parsed),
    }));
    Ok(())
}

fn record(
    endpoint: &HttpEndpoint,
    rows: &mut Vec<Value>,
    name: &str,
    path: &str,
    body: Option<Value>,
) -> Result<()> {
    record_projected(endpoint, rows, name, path, body, |v| v)
}

fn without_dates(mut value: Value) -> Value {
    if let Some(threads) = value.get_mut("threads").and_then(Value::as_array_mut) {
        for thread in threads {
            if let Some(obj) = thread.as_object_mut() {
                obj.remove("createdAt");
                obj.remove("updatedAt");
            }
        }
    }
    value
}

fn stream_case<F>(
    endpoint: &HttpEndpoint,
    rows: &mut Vec<Value>,
    name: &str,
    url: &str,
    frames: usize,
    after_connect: Option<F>,
) -> Result<()>
where
    F: FnOnce(&HttpEndpoint, &mut Vec<Value>) -> Result<()>,
{
    let timeout = Duration::from_secs(5);
    let mut reader = send_request(
        endpoint,
        "GET",
        url,
        &[
            ("Accept", "text/event-stream"),
            ("Origin", endpoint.origin.as_str()),
        ],
        None,
        timeout,
    )?;
    let head = read_http_head(&mut reader)?;
    if head.status != 200 {
        let raw = read_body_all(&mut reader, &head.headers)?;
        let body: Value =
            serde_json::from_slice(&raw).with_context(|| format!("{name}: invalid error json"))?;
        rows.push(json!({
            "name": name,
            "status": head.status,
            "body": body,
        }));
        return Ok(());
    }
    let mut selected_headers = Map::new();
    for key in [
        "content-type",
        "cache-control",
        "connection",
        "x-accel-buffering",
    ] {
        let value = head
            .headers
            .get(key)
            .map(|v| Value::String(v.clone()))
            .unwrap_or(Value::Null);
        selected_headers.insert(key.to_owned(), value);
    }
    let mut body_reader = BodyChunkReader::new(reader, &head.headers);
    let mut pending = String::new();
    let mut body = Vec::new();
    let mut callback = after_connect;
    while body.len() < frames {
        if let Some(end) = pending.find("\n\n") {
            let frame = pending[..end].to_owned();
            pending.drain(..end + 2);
            let item = if let Some(data) = frame.strip_prefix("data: ") {
                serde_json::from_str::<Value>(data)
                    .with_context(|| format!("{name}: invalid sse json frame"))?
            } else {
                Value::String(frame)
            };
            body.push(item);
            if body.len() == 1
                && let Some(cb) = callback.take()
            {
                cb(endpoint, rows)?;
            }
            continue;
        }
        let Some(chunk) = body_reader.read_more()? else {
            bail!("{name}: stream ended before bootstrap");
        };
        pending.push_str(&chunk);
    }
    rows.push(json!({
        "name": name,
        "status": head.status,
        "headers": Value::Object(selected_headers),
        "body": Value::Array(body),
    }));
    Ok(())
}

fn open_shutdown_stream(endpoint: &HttpEndpoint, path: &str) -> Result<(BodyChunkReader, String)> {
    let timeout = Duration::from_secs(5);
    let mut reader = send_request(endpoint, "GET", path, &[], None, timeout)?;
    let head = read_http_head(&mut reader)?;
    if head.status != 200 {
        bail!("shutdown stream rejected: {}", head.status);
    }
    let mut body_reader = BodyChunkReader::new(reader, &head.headers);
    let mut pending = String::new();
    while !pending.contains("\n\n") {
        let Some(chunk) = body_reader.read_more()? else {
            bail!("shutdown stream did not start");
        };
        pending.push_str(&chunk);
    }
    Ok((body_reader, pending))
}

fn drain_shutdown_stream(mut body_reader: BodyChunkReader, mut received: String) -> Result<()> {
    while let Some(chunk) = body_reader.read_more()? {
        received.push_str(&chunk);
    }
    if received != ": connected\n\ndata: [DONE]\n\n" {
        bail!("unexpected shutdown stream: {received:?}");
    }
    Ok(())
}

fn run_client_sequence(
    endpoint: &HttpEndpoint,
    case_set: &str,
    shutdown_pid: Option<i32>,
) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    record(
        endpoint,
        &mut rows,
        "cold_state",
        &format!("{SESSIONS}/lifecycle-missing/state"),
        None,
    )?;
    record(
        endpoint,
        &mut rows,
        "create_explicit",
        SESSIONS,
        Some(json!({
            "sessionId": "lifecycle-host",
            "resourceId": "local",
            "threadId": "lifecycle-first",
            "tags": {"team": "synthetic", "currentModeId": "ignored", "ownerId": "ignored"}
        })),
    )?;
    record(
        endpoint,
        &mut rows,
        "idempotent_host",
        SESSIONS,
        Some(json!({"sessionId": "lifecycle-host"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "explicit_state",
        &format!("{SESSIONS}/lifecycle-host/state"),
        None,
    )?;
    record(
        endpoint,
        &mut rows,
        "explicit_resource",
        &format!("{SESSIONS}/lifecycle-host/resource"),
        None,
    )?;
    record(
        endpoint,
        &mut rows,
        "switch_exact_thread",
        SESSIONS,
        Some(json!({"sessionId": "lifecycle-host", "threadId": "lifecycle-second"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "resume_by_thread",
        SESSIONS,
        Some(json!({"sessionId": "lifecycle-first"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "reuse_resource",
        SESSIONS,
        Some(json!({"resourceId": "local"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "mismatched_resource",
        SESSIONS,
        Some(json!({"sessionId": "lifecycle-host", "resourceId": "foreign-synthetic"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "unauthorized_explicit_resource",
        SESSIONS,
        Some(json!({"sessionId": "lifecycle-other", "resourceId": "foreign-synthetic"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "malformed_fields",
        SESSIONS,
        Some(json!({"sessionId": 5, "resourceId": false, "threadId": [], "tags": {"team": 5}})),
    )?;
    record(
        endpoint,
        &mut rows,
        "body_scope_removed",
        SESSIONS,
        Some(json!({"resourceId": "local", "sessionScope": "retired"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "query_scope_removed",
        &format!("{SESSIONS}?sessionScope=retired"),
        Some(json!({"resourceId": "local"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "missing_ids",
        SESSIONS,
        Some(json!({"threadId": "synthetic"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "collision_foreign_thread",
        SESSIONS,
        Some(json!({
            "sessionId": "lifecycle-collision",
            "resourceId": "local",
            "threadId": "lifecycle-foreign-thread"
        })),
    )?;
    record(
        endpoint,
        &mut rows,
        "session_only_new_resource",
        SESSIONS,
        Some(json!({"sessionId": "lifecycle-new", "threadId": "lifecycle-new-thread"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "existing_own_thread_keeps_tags",
        SESSIONS,
        Some(json!({
            "sessionId": "lifecycle-host",
            "threadId": "lifecycle-first",
            "tags": {"team": "different"}
        })),
    )?;
    record(
        endpoint,
        &mut rows,
        "empty_session_id",
        SESSIONS,
        Some(json!({
            "sessionId": "",
            "resourceId": "local",
            "threadId": "lifecycle-empty-session"
        })),
    )?;
    record(
        endpoint,
        &mut rows,
        "empty_resource_id",
        SESSIONS,
        Some(json!({"resourceId": "", "threadId": "lifecycle-empty-resource"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "non_object_tags",
        SESSIONS,
        Some(json!({"resourceId": "local", "tags": ["synthetic"]})),
    )?;
    record(
        endpoint,
        &mut rows,
        "unknown_fields",
        SESSIONS,
        Some(json!({"resourceId": "local", "ignore": "synthetic"})),
    )?;
    record(
        endpoint,
        &mut rows,
        "both_scopes",
        &format!("{SESSIONS}?sessionScope=retired"),
        Some(json!({"resourceId": "local", "sessionScope": Value::Null})),
    )?;
    record(
        endpoint,
        &mut rows,
        "bad_body_and_foreign_resource",
        SESSIONS,
        Some(json!({"resourceId": "foreign-synthetic", "threadId": []})),
    )?;

    if case_set == "thread-lists" {
        record_projected(
            endpoint,
            &mut rows,
            "aliased_thread_list",
            &format!("{SESSIONS}/lifecycle-host/threads"),
            None,
            without_dates,
        )?;
        record_projected(
            endpoint,
            &mut rows,
            "resource_thread_list",
            &format!("{SESSIONS}/local/threads"),
            None,
            without_dates,
        )?;
        record(
            endpoint,
            &mut rows,
            "foreign_thread_list",
            &format!("{SESSIONS}/lifecycle-foreign-thread/threads"),
            None,
        )?;
    }

    if case_set == "model-selection" {
        let model_path = format!("{SESSIONS}/lifecycle-host/model");
        let model_path_clone = model_path.clone();
        stream_case(
            endpoint,
            &mut rows,
            "model_live_stream",
            &format!("{SESSIONS}/lifecycle-host/stream?displayState=false"),
            5,
            Some(move |ep: &HttpEndpoint, r: &mut Vec<Value>| {
                record(
                    ep,
                    r,
                    "model_undeclared_custom",
                    &model_path_clone,
                    Some(json!({"modelId": "custom/synthetic/not-declared"})),
                )?;
                record(
                    ep,
                    r,
                    "model_with_thinking_level",
                    &model_path_clone,
                    Some(json!({"modelId": "synthetic/next", "thinkingLevel": "high"})),
                )?;
                record(
                    ep,
                    r,
                    "model_preserves_thinking_level",
                    &model_path_clone,
                    Some(json!({"modelId": "synthetic/keep-high"})),
                )?;
                Ok(())
            }),
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "model_alias_stream",
            &format!("{SESSIONS}/lifecycle-first/stream?displayState=false"),
            2,
            Some(|ep: &HttpEndpoint, r: &mut Vec<Value>| {
                record(
                    ep,
                    r,
                    "model_other_alias",
                    &format!("{SESSIONS}/lifecycle-first/model"),
                    Some(json!({"modelId": "synthetic/other-alias"})),
                )
            }),
        )?;
        record(
            endpoint,
            &mut rows,
            "model_cold_exact",
            &format!("{SESSIONS}/lifecycle-model-cold/model"),
            Some(json!({"modelId": "synthetic/cold"})),
        )?;
        record(
            endpoint,
            &mut rows,
            "model_invalid_level",
            &model_path,
            Some(json!({"modelId": "unused/invalid", "thinkingLevel": "impossible"})),
        )?;
        record(
            endpoint,
            &mut rows,
            "model_invalid_type",
            &model_path,
            Some(json!({"modelId": "unused/invalid", "thinkingLevel": 7})),
        )?;
        record(
            endpoint,
            &mut rows,
            "model_null_level",
            &model_path,
            Some(json!({"modelId": "unused/invalid", "thinkingLevel": Value::Null})),
        )?;
        record(
            endpoint,
            &mut rows,
            "model_missing_fields",
            &model_path,
            Some(json!({})),
        )?;
        record(
            endpoint,
            &mut rows,
            "model_multiple_issues",
            &model_path,
            Some(json!({"modelId": false, "thinkingLevel": 7})),
        )?;
        record(
            endpoint,
            &mut rows,
            "model_absent",
            &format!("{SESSIONS}/lifecycle-missing/model"),
            Some(json!({"modelId": "synthetic/absent"})),
        )?;
        record(
            endpoint,
            &mut rows,
            "model_foreign",
            &format!("{SESSIONS}/lifecycle-foreign-thread/model"),
            Some(json!({"modelId": "synthetic/foreign"})),
        )?;
        record(
            endpoint,
            &mut rows,
            "model_unknown_controller",
            "/api/agent-controller/unknown/sessions/lifecycle-host/model",
            Some(json!({"modelId": "synthetic/unknown"})),
        )?;
    }

    if case_set == "streams" {
        let path = format!("{SESSIONS}/lifecycle-host/stream");
        type StreamCallback = fn(&HttpEndpoint, &mut Vec<Value>) -> Result<()>;
        let no_cb: Option<StreamCallback> = None;
        stream_case(endpoint, &mut rows, "stream_default", &path, 2, no_cb)?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_full",
            &format!("{path}?displayState=true"),
            2,
            no_cb,
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_lean",
            &format!("{path}?displayState=false"),
            1,
            no_cb,
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_duplicate",
            &format!("{path}?displayState=false&displayState=true"),
            1,
            no_cb,
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_invalid",
            &format!("{path}?displayState=wat"),
            1,
            no_cb,
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_removed_scope",
            &format!("{path}?sessionScope=retired"),
            1,
            no_cb,
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_cold_exact_thread",
            &format!("{SESSIONS}/lifecycle-recovery/stream"),
            2,
            no_cb,
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_restored_full",
            &format!("{SESSIONS}/lifecycle-retained/stream"),
            2,
            no_cb,
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_restored_lean",
            &format!("{SESSIONS}/lifecycle-retained/stream?displayState=false"),
            2,
            no_cb,
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_cold_absent",
            &format!("{SESSIONS}/lifecycle-missing/stream"),
            1,
            no_cb,
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_foreign",
            &format!("{SESSIONS}/lifecycle-foreign-thread/stream"),
            1,
            no_cb,
        )?;
        stream_case(
            endpoint,
            &mut rows,
            "stream_unknown_controller",
            "/api/agent-controller/unknown/sessions/lifecycle-host/stream",
            1,
            no_cb,
        )?;
        if let Some(pid_raw) = shutdown_pid {
            let drain_path = format!("{path}?displayState=false");
            let first = open_shutdown_stream(endpoint, &drain_path)?;
            let second = open_shutdown_stream(endpoint, &drain_path)?;
            let pid = Pid::from_raw(pid_raw).context("invalid shutdown pid")?;
            kill_process(pid, Signal::TERM).context("send SIGTERM to lab server")?;
            let h1 = thread::spawn(move || drain_shutdown_stream(first.0, first.1));
            let h2 = thread::spawn(move || drain_shutdown_stream(second.0, second.1));
            h1.join()
                .map_err(|_| anyhow::anyhow!("drain thread 1 failed"))??;
            h2.join()
                .map_err(|_| anyhow::anyhow!("drain thread 2 failed"))??;
            eprintln!("Native SIGTERM drained both live SSE connections through [DONE] and EOF");
        }
    }

    Ok(rows)
}

struct LabGuard {
    root: PathBuf,
    pgdata: PathBuf,
    server: Option<Child>,
}

impl LabGuard {
    fn stop_server(&mut self) {
        if let Some(mut child) = self.server.take() {
            if let Ok(raw) = i32::try_from(child.id())
                && let Some(pid) = Pid::from_raw(raw)
            {
                let _ = kill_process_group(pid, Signal::TERM);
            }
            let _ = child.wait();
        }
    }
}

impl Drop for LabGuard {
    fn drop(&mut self) {
        self.stop_server();
        let _ = Command::new("pg_ctl")
            .args(["-D"])
            .arg(&self.pgdata)
            .args(["-w", "stop", "-m", "fast"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn make_temp_dir(prefix: &str) -> Result<PathBuf> {
    let base = env::var_os("TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(env::temp_dir);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    for attempt in 0..64u32 {
        let candidate = base.join(format!("{prefix}-{pid}-{stamp}-{attempt}"));
        if fs::create_dir(&candidate).is_ok() {
            return Ok(candidate);
        }
    }
    bail!("failed to create temporary directory")
}

fn run_cmd(program: &str, args: &[&str]) -> Result<String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .with_context(|| format!("spawn {program}"))?;
    ensure!(
        output.status.success(),
        "{program} {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_psql(db: &str, sql: &str) -> Result<String> {
    let mut child = Command::new("psql")
        .args(["-XqAt", "-v", "ON_ERROR_STOP=1", db])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("spawn psql")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(sql.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "psql failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn wait_ready(endpoint: &HttpEndpoint, server: &mut Child, log_path: &Path) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(150);
    while Instant::now() < deadline {
        if let Ok(mut reader) = send_request(
            endpoint,
            "GET",
            "/health",
            &[],
            None,
            Duration::from_secs(1),
        ) && let Ok(head) = read_http_head(&mut reader)
            && (200..300).contains(&head.status)
        {
            return Ok(());
        }
        if let Some(status) = server.try_wait()? {
            let log = fs::read_to_string(log_path).unwrap_or_default();
            bail!("server exited early ({status}):\n{log}");
        }
        thread::sleep(Duration::from_millis(200));
    }
    let log = fs::read_to_string(log_path).unwrap_or_default();
    bail!("server did not become ready:\n{log}")
}

fn run_native_lab(binary: &Path, case_set: &str) -> Result<Value> {
    let binary = binary
        .canonicalize()
        .with_context(|| format!("resolve binary {}", binary.display()))?;
    let root = make_temp_dir("pg-lifecycle")?;
    let pgdata = root.join("pgdata");
    let pgsock = root.join("pgsock");
    let home = root.join("home");
    fs::create_dir_all(&pgsock)?;
    fs::create_dir_all(&home)?;
    let mut guard = LabGuard {
        root: root.clone(),
        pgdata: pgdata.clone(),
        server: None,
    };
    let pgdata_str = pgdata.display().to_string();
    let pglog_str = root.join("pg.log").display().to_string();
    let opts = format!("-h 127.0.0.1 -p {DB_PORT} -k {}", pgsock.display());
    run_cmd(
        "initdb",
        &["-D", &pgdata_str, "--auth=trust", "--username=factory"],
    )?;
    run_cmd(
        "pg_ctl",
        &[
            "-D",
            &pgdata_str,
            "-w",
            "-t",
            "10",
            "-o",
            &opts,
            "-l",
            &pglog_str,
            "start",
        ],
    )?;
    let port_str = DB_PORT.to_string();
    run_cmd(
        "createdb",
        &["-h", "127.0.0.1", "-p", &port_str, "-U", "factory", DB_NAME],
    )?;
    let db_psql = format!("postgres://factory@127.0.0.1:{DB_PORT}/{DB_NAME}");
    let db_native = format!("postgres://factory:factory@127.0.0.1:{DB_PORT}/{DB_NAME}");
    let log_path = root.join("native.log");
    let log_file = fs::File::create(&log_path)?;
    let log_err = log_file.try_clone()?;
    let mut cmd = Command::new(&binary);
    cmd.env_clear()
        .env("PATH", "/nonexistent")
        .env("HOME", &home)
        .env("SCARLETT_PARITY_DISPOSABLE_DB", "yes")
        .env("DATABASE_URL", &db_native)
        .env("SCARLETT_PARITY_NATIVE_ONLY", "yes")
        .env("FACTORY_CREDENTIAL_ENCRYPTION_KEY", ENCRYPTION_KEY)
        .env("PORT", "4127")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .process_group(0);
    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawn {}", binary.display()))?;
    let endpoint = HttpEndpoint::parse(DEFAULT_BASE)?;
    wait_ready(&endpoint, &mut child, &log_path)?;
    let server_pid = i32::try_from(child.id())?;
    guard.server = Some(child);

    run_psql(
        &db_psql,
        "INSERT INTO scarlett_threads (id,\"resourceId\",title,metadata,\"createdAt\",\"updatedAt\") \
         VALUES ('lifecycle-foreign-thread','foreign-synthetic','Private synthetic','{}',now(),now());\n",
    )?;
    if case_set == "model-selection" {
        run_psql(
            &db_psql,
            "INSERT INTO scarlett_threads (id,\"resourceId\",title,metadata,\"createdAt\",\"updatedAt\") \
             VALUES ('lifecycle-model-cold','local','Cold model selection',\
             '{\"currentModeId\":\"build\",\"currentModelId\":\"synthetic/before\",\"modelPersistenceVersion\":2,\"thinkingLevel\":\"low\",\"customTag\":\"untouched\"}',\
             now() - interval '1 day',now() - interval '1 day');\n",
        )?;
    }
    if case_set == "streams" {
        run_psql(
            &db_psql,
            "INSERT INTO scarlett_threads (id,\"resourceId\",title,metadata,\"createdAt\",\"updatedAt\") \
             VALUES \
             ('lifecycle-recovery','local','Owned synthetic','{}',now(),now()), \
             ('lifecycle-retained','local','Retained progress synthetic','{\"tokenUsage\":{\"promptTokens\":9,\"completionTokens\":3,\"totalTokens\":12}}',now(),now());\n\
             INSERT INTO scarlett_observational_memory \
             (id,\"lookupKey\",scope,\"resourceId\",\"threadId\",\"activeObservations\",\"originType\",config,\
             \"generationCount\",\"pendingMessageTokens\",\"totalTokensObserved\",\"observationTokenCount\",\"isObserving\",\
             \"isReflecting\",\"bufferedObservationChunks\",\"bufferedReflection\",\"bufferedReflectionTokens\",\
             \"bufferedReflectionInputTokens\",\"isBufferingObservation\",\"isBufferingReflection\",\"lastBufferedAtTokens\",\"createdAt\",\"updatedAt\") \
             VALUES ('lifecycle-om','thread:lifecycle-retained','thread','local','lifecycle-retained','Synthetic notes','initial',\
             '{\"observation\":{\"messageTokens\":100},\"reflection\":{\"observationTokens\":{\"max\":200}}}',\
             2,24,31,10,false,false,'[{\"messageTokens\":8,\"tokenCount\":3}]','Synthetic reflection',4,5,true,false,0,now(),now());\n",
        )?;
    }

    let shutdown_pid = (case_set == "streams").then_some(server_pid);
    let requests = match run_client_sequence(&endpoint, case_set, shutdown_pid) {
        Ok(rows) => rows,
        Err(error) => {
            if let Ok(log) = fs::read_to_string(&log_path) {
                eprint!("{log}");
            }
            return Err(error);
        }
    };
    if shutdown_pid.is_some()
        && let Some(mut child) = guard.server.take()
    {
        let _ = child.wait();
    }
    let rows_json = run_psql(
        &db_psql,
        "SELECT COALESCE(json_agg(json_build_object('id',id,'resourceId',\"resourceId\",'title',title,'metadata',metadata) ORDER BY id),'[]'::json) \
         FROM scarlett_threads WHERE id LIKE 'lifecycle-%';\n",
    )?;
    let threads: Value = serde_json::from_str(rows_json.trim()).context("parse threads json")?;
    Ok(json!({
        "requests": requests,
        "threads": threads,
    }))
}

fn run() -> Result<()> {
    let mut base: Option<String> = None;
    let mut native_binary: Option<PathBuf> = None;
    let mut client_only = false;
    let mut positional: Vec<String> = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--base" => {
                base = Some(args.next().context("missing value for --base")?);
                client_only = true;
            }
            "--client-only" => client_only = true,
            "--native-binary" => {
                native_binary = Some(PathBuf::from(
                    args.next().context("missing value for --native-binary")?,
                ));
            }
            other => positional.push(other.to_owned()),
        }
    }

    if client_only
        || (native_binary.is_none()
            && positional.len() <= 1
            && positional.first().is_none_or(|a| {
                matches!(a.as_str(), "thread-lists" | "streams" | "model-selection")
            }))
    {
        let case_set = positional.first().map(String::as_str).unwrap_or("");
        let endpoint = HttpEndpoint::parse(base.as_deref().unwrap_or(DEFAULT_BASE))?;
        let shutdown_pid = env::var("SCARLETT_SSE_LAB_PID")
            .ok()
            .filter(|v| !v.is_empty())
            .map(|v| v.parse::<i32>())
            .transpose()
            .context("invalid SCARLETT_SSE_LAB_PID")?;
        let rows = run_client_sequence(&endpoint, case_set, shutdown_pid)?;
        print!("{}", serde_json::to_string(&rows)?);
        return Ok(());
    }

    let (binary, case_set) = if let Some(bin) = native_binary {
        (bin, positional.first().cloned().unwrap_or_default())
    } else {
        let first = PathBuf::from(positional.first().context("missing native binary path")?);
        let second = positional.get(1).cloned().unwrap_or_default();
        (first, second)
    };
    let combined = run_native_lab(&binary, &case_set)?;
    println!("{}", serde_json::to_string_pretty(&combined)?);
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
