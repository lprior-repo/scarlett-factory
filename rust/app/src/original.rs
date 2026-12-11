/*
MIT License

Copyright (c) 2026 Erkam Yaman (erkamyaman)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
*/

use std::ffi::OsString;
use std::io::Write;
use std::net::{Ipv6Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

pub(crate) fn root() -> PathBuf {
    root_for(
        std::env::var_os("SCARLETT_PARITY_ORIGINAL_ROOT"),
        native_only(),
    )
}

pub(crate) fn native_only() -> bool {
    std::env::var("SCARLETT_PARITY_NATIVE_ONLY").as_deref() == Ok("yes")
}

fn root_for(override_root: Option<OsString>, parity_only: bool) -> PathBuf {
    if let Some(root) = override_root.filter(|_| parity_only) {
        return PathBuf::from(root);
    }
    PathBuf::from(match option_env!("RUST_ANYTHING_REPO") {
        Some(root) => root,
        None => concat!(env!("CARGO_MANIFEST_DIR"), "/../.."),
    })
}
const RUN: &[&str] = &["npm", "run", "dev"];
const FALLBACK_LOG: &str = "RUST_ANYTHING_FALLBACK_LOG";
const READY: Option<&str> = None;

fn resolve(word: &str, port: u16) -> OsString {
    let word = word.replace("{port}", &port.to_string());
    if word.starts_with('-') {
        return word.into();
    }
    let path = root().join(&word);
    let looks_like_path = word.contains('/') || word.contains('\\') || path.is_file();
    if looks_like_path && path.exists() {
        return std::path::absolute(&path).unwrap_or(path).into_os_string();
    }
    word.into()
}

fn log() -> Option<std::fs::File> {
    let path = std::env::var_os(FALLBACK_LOG)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
}

pub fn report_fallbacks() {
    let _ = log();
}

#[derive(Clone)]
pub struct Original {
    base: String,
    client: reqwest::Client,
    child: Arc<Running>,
}

struct Running(Mutex<Option<Child>>);

impl Running {
    fn signal(&self, signal: &str) {
        if let Ok(slot) = self.0.lock()
            && let Some(child) = slot.as_ref()
        {
            #[cfg(unix)]
            let _ = Command::new("kill")
                .args([signal, "--", &format!("-{}", child.id())])
                .stderr(Stdio::null())
                .status();
            #[cfg(windows)]
            if signal == "-KILL" {
                let _ = Command::new("taskkill")
                    .args(["/T", "/F", "/PID", &child.id().to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }

    fn exited(&self) -> Option<std::process::ExitStatus> {
        let mut slot = self.0.lock().ok()?;
        slot.as_mut()?.try_wait().ok().flatten()
    }

    fn stop(&self) {
        self.signal("-KILL");
        if let Ok(mut slot) = self.0.lock()
            && let Some(mut child) = slot.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn free_port() -> u16 {
    for _ in 0..16 {
        let v4 = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let port = v4.local_addr().expect("a free port").port();
        match TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port))) {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            _ => return port,
        }
    }
    panic!("no free loopback port");
}

impl Original {
    pub async fn start() -> Self {
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("an HTTP client");
        let (program, rest) = RUN.split_first().expect("the original's command");
        let mut attempt = 0;
        'start: loop {
            attempt += 1;
            let port = free_port();
            let mut command = Command::new(resolve(program, port));
            command
                .args(rest.iter().map(|w| resolve(w, port)))
                .args(std::env::args_os().skip(1))
                .current_dir(root())
                .env("PORT", port.to_string())
                .env_remove(FALLBACK_LOG)
                .env_remove(journal::ENV)
                .stdin(Stdio::null());
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            #[cfg(unix)]
            let (mut interrupt, mut terminate) = {
                use tokio::signal::unix::{SignalKind, signal};
                (
                    signal(SignalKind::interrupt()).expect("a SIGINT handler"),
                    signal(SignalKind::terminate()).expect("a SIGTERM handler"),
                )
            };
            let running = Arc::new(Running(Mutex::new(Some(
                command.spawn().expect("starting the original"),
            ))));
            #[cfg(unix)]
            {
                let running = Arc::downgrade(&running);
                tokio::spawn(async move {
                    let signal = tokio::select! {
                        _ = interrupt.recv() => "-INT",
                        _ = terminate.recv() => "-TERM",
                    };
                    STOPPING.store(true, std::sync::atomic::Ordering::Relaxed);
                    if (signal == "-INT" || !STARTED.load(std::sync::atomic::Ordering::Relaxed))
                        && let Some(running) = running.upgrade()
                    {
                        running.signal(signal);
                    }
                });
            }
            let deadline = Instant::now().checked_add(Duration::from_secs(30));
            loop {
                let mut up = None;
                for host in ["127.0.0.1", "[::1]"] {
                    let left = deadline.map_or(Duration::from_secs(5), |d| {
                        d.saturating_duration_since(Instant::now())
                            .min(Duration::from_secs(5))
                    });
                    let answers = if let Some(request) = READY {
                        let (method, path) = request.split_once(' ').unwrap_or(("GET", request));
                        let method = reqwest::Method::from_bytes(method.as_bytes())
                            .unwrap_or(reqwest::Method::GET);
                        let url = format!("http://{host}:{port}{path}");
                        left > Duration::ZERO
                            && tokio::time::timeout(left, client.request(method, url).send())
                                .await
                                .is_ok_and(|r| r.is_ok_and(|resp| resp.status().is_success()))
                    } else {
                        let ip = host.trim_matches(['[', ']']);
                        left > Duration::ZERO
                            && tokio::time::timeout(
                                left,
                                tokio::net::TcpStream::connect((ip, port)),
                            )
                            .await
                            .is_ok_and(|r| r.is_ok())
                    };
                    if answers {
                        up = Some(host);
                        break;
                    }
                }
                if STOPPING.load(std::sync::atomic::Ordering::Relaxed) {
                    panic!("stopped before the original listened on port {port}");
                }
                if let Some(status) = running.exited() {
                    let taken = std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
                        || std::net::TcpStream::connect((Ipv6Addr::LOCALHOST, port)).is_ok();
                    if taken && attempt < 3 {
                        continue 'start;
                    }
                    panic!("the original exited ({status}) before listening on port {port}");
                }
                if let Some(host) = up {
                    STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
                    return Original {
                        base: format!("http://{host}:{port}"),
                        client,
                        child: running,
                    };
                }
                if !deadline.is_none_or(|d| Instant::now() < d) {
                    panic!("the original did not listen on port {port}");
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    pub fn stop(&self) {
        self.child.stop();
    }
}

async fn journal_http(
    method: &str,
    target: &str,
    sent: &Option<axum::body::Bytes>,
    status: Option<u16>,
) {
    if let Some(sent) = sent {
        let (method, target, sent) = (method.to_string(), target.to_string(), sent.clone());
        let _ = tokio::task::spawn_blocking(move || {
            journal::record_http(&method, &target, &sent, status);
        })
        .await;
    }
}

pub async fn proxy(State(original): State<Original>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let target = parts
        .uri
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .to_string();
    if let Some(mut file) = log() {
        let _ = writeln!(file, "{} {target}", parts.method);
    }
    let Ok(body) = axum::body::to_bytes(body, 64 * 1024 * 1024).await else {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            "front door: request body too large or unreadable",
        )
            .into_response();
    };
    let method = parts.method.to_string();
    let sent = journal::enabled().then(|| body.clone());
    let mut request = original
        .client
        .request(parts.method, format!("{}{target}", original.base))
        .body(body);
    let conn_headers: Vec<String> = parts
        .headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    for (name, value) in &parts.headers {
        let lower = name.as_str().to_ascii_lowercase();
        let hop = matches!(
            lower.as_str(),
            "connection"
                | "keep-alive"
                | "proxy-connection"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "content-length"
        ) || conn_headers.iter().any(|h| h == &lower);
        if name == header::HOST || name == header::ORIGIN || !hop {
            request = request.header(name, value);
        }
    }
    match request.send().await {
        Ok(answer) => {
            let status = answer.status();
            let mut response = Response::builder().status(status);
            for (name, value) in answer.headers() {
                if name != header::TRANSFER_ENCODING && name != header::CONNECTION {
                    response = response.header(name, value);
                }
            }
            journal_http(&method, &target, &sent, Some(status.as_u16())).await;
            response
                .body(Body::new(reqwest::Body::from(answer)))
                .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
        }
        Err(e) => {
            journal_http(&method, &target, &sent, None).await;
            (
                StatusCode::BAD_GATEWAY,
                format!("front door: the original did not answer: {e}"),
            )
                .into_response()
        }
    }
}

#[allow(dead_code)]
mod journal {

    use std::ffi::OsString;
    use std::io::Write;

    pub const ENV: &str = "RUST_ANYTHING_FALLBACK_JOURNAL";
    pub const MAX_FILE: u64 = 1024 * 1024;
    pub const MAX_LINE: usize = 64 * 1024;
    pub const HTTP_STATUS_MIN: u16 = 100;
    pub const HTTP_STATUS_MAX: u16 = 999;

    pub fn fnv(bytes: &[u8]) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for b in bytes {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        format!("{hash:016x}")
    }

    fn target() -> Option<OsString> {
        std::env::var_os(ENV).filter(|path| !path.is_empty())
    }

    pub fn enabled() -> bool {
        target().is_some()
    }

    fn quote(text: &str, out: &mut String) {
        out.push('"');
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
                c => out.push(c),
            }
        }
        out.push('"');
    }

    pub fn cli_line(args: &[OsString], stdin: Option<&[u8]>, status: u8) -> String {
        let mut lossy = false;
        let mut line = String::from("{\"v\":1,\"kind\":\"cli\",\"args\":[");
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                line.push(',');
            }
            match arg.to_str() {
                Some(text) => quote(text, &mut line),
                None => {
                    lossy = true;
                    quote(&arg.to_string_lossy(), &mut line);
                }
            }
        }
        line.push(']');
        if lossy {
            line.push_str(",\"lossy\":true");
        }
        if let Some(input) = stdin {
            line.push_str(&format!(
                ",\"stdin_bytes\":{},\"stdin_fnv\":\"{}\"",
                input.len(),
                fnv(input)
            ));
        }
        line.push_str(&format!(",\"status\":{status}}}"));
        bounded(line)
    }

    pub fn http_line(method: &str, path: &str, body: &[u8], status: Option<u16>) -> String {
        if !path.starts_with('/') {
            return skipped(path.len(), path.as_bytes());
        }
        let status = status.filter(|s| (HTTP_STATUS_MIN..=HTTP_STATUS_MAX).contains(s));
        let mut line = String::from("{\"v\":1,\"kind\":\"http\",\"method\":");
        quote(method, &mut line);
        line.push_str(",\"path\":");
        quote(path, &mut line);
        if !body.is_empty() {
            line.push_str(&format!(
                ",\"body_bytes\":{},\"body_fnv\":\"{}\"",
                body.len(),
                fnv(body)
            ));
        }
        if let Some(status) = status {
            line.push_str(&format!(",\"status\":{status}"));
        }
        line.push('}');
        bounded(line)
    }

    fn skipped(bytes: usize, what: &[u8]) -> String {
        format!(
            "{{\"v\":1,\"kind\":\"skipped\",\"bytes\":{bytes},\"fnv\":\"{}\"}}",
            fnv(what)
        )
    }

    fn bounded(line: String) -> String {
        if line.len() > MAX_LINE {
            skipped(line.len(), line.as_bytes())
        } else {
            line
        }
    }

    #[cfg(unix)]
    fn is_standard_stream(file: &std::fs::File) -> bool {
        use std::os::fd::AsFd;
        use std::os::unix::fs::MetadataExt;
        let Ok(mine) = file.metadata() else {
            return true;
        };
        [
            std::io::stdout().as_fd().try_clone_to_owned(),
            std::io::stderr().as_fd().try_clone_to_owned(),
        ]
        .into_iter()
        .flatten()
        .any(|fd| {
            std::fs::File::from(fd)
                .metadata()
                .is_ok_and(|m| m.dev() == mine.dev() && m.ino() == mine.ino())
        })
    }

    #[cfg(not(unix))]
    fn is_standard_stream(_file: &std::fs::File) -> bool {
        false
    }

    pub fn append_to(path: &std::ffi::OsStr, line: &str) {
        match std::fs::metadata(path) {
            Ok(meta) if meta.is_file() => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            _ => return,
        }
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let Ok(mut file) = options.open(path) else {
            return;
        };
        match file.metadata() {
            Ok(meta) if meta.is_file() && meta.len() < MAX_FILE => {}
            _ => return,
        }
        if is_standard_stream(&file) {
            return;
        }
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        let _ = file.write_all(&bytes);
    }

    fn append(line: &str) {
        if let Some(path) = target() {
            append_to(&path, line);
        }
    }

    pub fn record_cli(args: &[OsString], stdin: Option<&[u8]>, status: u8) {
        if enabled() {
            append(&cli_line(args, stdin, status));
        }
    }

    pub fn record_http(method: &str, path: &str, body: &[u8], status: Option<u16>) {
        if enabled() {
            append(&http_line(method, path, body, status));
        }
    }
}

pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("a SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod root_tests {
    use super::root_for;
    use std::ffi::OsString;
    use std::path::PathBuf;

    #[test]
    fn override_is_ignored_outside_native_only_parity_launches() {
        let compiled = root_for(None, false);
        assert_eq!(
            root_for(Some(OsString::from("/lab/original")), false),
            compiled
        );
    }

    #[test]
    fn override_is_honored_in_native_only_parity_launches() {
        assert_eq!(
            root_for(Some(OsString::from("/lab/original")), true),
            PathBuf::from("/lab/original")
        );
    }
}
