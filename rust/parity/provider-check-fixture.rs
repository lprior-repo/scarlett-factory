//! Local-only OpenAI-compatible oracle. Bind is fixed at 127.0.0.1:43932.
//! Routes are selected by the first URL path segment: /success, /filter,
//! /malformed, /json-error, /html-error, /redirect, /oversize, /cas,
//! /hold/check, /hold/save.
//! Each has GET /models; completion routes accept POST /chat/completions.
//! /health is readiness-only and omitted from the argv[1] JSONL request log.
//! /hold/{check,save}/models waits for a corresponding release file next to
//! the request log, so the test can commit another edit before the response.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const ADDRESS: &str = "127.0.0.1:43932";
const MAX_REQUEST: usize = 8 * 1024 * 1024;
const TWO_MIB: usize = 2 * 1024 * 1024;

struct Fixture {
    log: Mutex<std::fs::File>,
    barriers: std::path::PathBuf,
}

#[derive(Debug)]
struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn json_quote(text: &str) -> String {
    let mut out = String::from("\"");
    text.chars().for_each(|ch| match ch {
        '"' => out.push_str("\\\""),
        '\\' => out.push_str("\\\\"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
        c => out.push(c),
    });
    out.push('"');
    out
}

fn log_request(log: &Mutex<std::fs::File>, request: &Request) -> std::io::Result<()> {
    let headers = request
        .headers
        .iter()
        .map(|(name, value)| format!("[{},{}]", json_quote(name), json_quote(value)))
        .collect::<Vec<_>>()
        .join(",");
    let body = String::from_utf8_lossy(&request.body);
    let row = format!(
        "{{\"method\":{},\"path\":{},\"headers\":[{}],\"body\":{}}}\n",
        json_quote(&request.method),
        json_quote(&request.target),
        headers,
        json_quote(&body)
    );
    log.lock()
        .map_err(|_| std::io::Error::other("request log mutex poisoned"))?
        .write_all(row.as_bytes())
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Request> {
    let mut bytes = Vec::new();
    let mut scratch = [0_u8; 8192];
    let boundary = loop {
        let count = stream.read(&mut scratch)?;
        if count == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "request ended",
            ));
        }
        bytes.extend_from_slice(&scratch[..count]);
        if bytes.len() > MAX_REQUEST {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "request too large",
            ));
        }
        if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let head = String::from_utf8_lossy(&bytes[..boundary - 4]);
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or_default().to_owned();
    let target = first.next().unwrap_or_default().to_owned();
    let headers = lines
        .filter_map(|line| {
            line.split_once(':')
                .map(|(name, value)| (name.to_owned(), value.trim().to_owned()))
        })
        .collect::<Vec<_>>();
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0)
        .min(MAX_REQUEST);
    while bytes.len() < boundary + length {
        let count = stream.read(&mut scratch)?;
        if count == 0 {
            break;
        }
        bytes.extend_from_slice(&scratch[..count]);
    }
    let end = bytes.len().min(boundary + length);
    Ok(Request {
        method,
        target,
        headers,
        body: bytes[boundary..end].to_vec(),
    })
}

fn response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    extra: &str,
) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

fn route(stream: &mut TcpStream, request: Request, fixture: &Fixture) -> std::io::Result<()> {
    if request.method == "GET" && request.target == "/health" {
        return response(stream, "200 OK", "text/plain", b"ready", "");
    }
    log_request(&fixture.log, &request)?;
    let route = request.target.split('?').next().unwrap_or_default();
    if route == "/redirect/models" {
        return response(
            stream,
            "302 Found",
            "application/json",
            b"{}",
            "Location: /success/models\r\n",
        );
    }
    match route {
        "/hold/check/models" => wait_for_edit(fixture, "release-check")?,
        "/hold/save/models" => wait_for_edit(fixture, "release-save")?,
        _ => {}
    }
    match route {
        "/success/models" | "/cas/models" | "/hold/check/models" | "/hold/save/models" => response(stream, "200 OK", "application/json", br#"{"data":[{"id":"alpha"},{"id":"beta"}]}"#, ""),
        "/success/chat/completions" | "/cas/chat/completions" => response(stream, "200 OK", "text/event-stream", b"data: {\"choices\":[{\"delta\":{\"content\":\"yes\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n", ""),
        "/filter/models" => response(stream, "200 OK", "application/json", br#"{"data":[{"id":" zebra "},{"id":"alpha"},{"id":"zebra"},{"id":"control\u001bvalue"},{"id":"synthetic-secret-key"},{"id":"beta"}]}"#, ""),
        "/malformed/models" => response(stream, "200 OK", "application/json", b"{not-json", ""),
        "/json-error/models" | "/json-error/chat/completions" => response(stream, "401 Unauthorized", "application/json", br#"{"error":{"message":"denied synthetic-secret-key; detail stays local"}}"#, ""),
        "/html-error/models" | "/html-error/chat/completions" => response(stream, "502 Bad Gateway", "text/html; charset=utf-8", b"<!doctype html><title>Fixture unavailable</title><p>echo synthetic-secret-key &amp; upstream detail</p>", ""),
        "/oversize/models" => oversize(stream, "application/json"),
        "/oversize/chat/completions" => oversize(stream, "text/event-stream"),
        _ => response(stream, "404 Not Found", "text/plain", b"unknown fixture route", ""),
    }
}

fn wait_for_edit(fixture: &Fixture, marker: &str) -> std::io::Result<()> {
    let release = fixture.barriers.join(marker);
    let deadline = Instant::now() + Duration::from_secs(6);
    while !release.try_exists()? {
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("no edit released {marker}"),
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

fn oversize(stream: &mut TcpStream, content_type: &str) -> std::io::Result<()> {
    let body = vec![b' '; TWO_MIB + 1];
    response(stream, "200 OK", content_type, &body, "")
}

fn serve(mut stream: TcpStream, fixture: Arc<Fixture>) {
    if let Ok(request) = read_request(&mut stream) {
        if let Err(error) = route(&mut stream, request, &fixture) {
            eprintln!("fixture response failed: {error}");
        }
    }
}

fn main() -> std::io::Result<()> {
    let path = std::env::args_os().nth(1).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "argv[1] request log path required",
        )
    })?;
    let path = std::path::Path::new(&path);
    let fixture = Arc::new(Fixture {
        log: Mutex::new(OpenOptions::new().create(true).append(true).open(path)?),
        barriers: path
            .parent()
            .map_or_else(std::path::PathBuf::new, Into::into),
    });
    let listener = TcpListener::bind(ADDRESS)?;
    eprintln!("provider fixture ready at {ADDRESS}; GET /health is not logged");
    listener
        .incoming()
        .filter_map(Result::ok)
        .for_each(|stream| {
            let shared = Arc::clone(&fixture);
            let _ = thread::Builder::new()
                .name("provider-fixture-request".to_owned())
                .spawn(move || serve(stream, shared));
        });
    Ok(())
}
