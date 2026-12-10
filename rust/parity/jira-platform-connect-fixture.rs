//! Loopback-only Mastra Platform Connect oracle for the Jira platform status route.
//! Bind is fixed at 127.0.0.1:44208. Select a response profile with the base URL path
//! prefix, for example http://127.0.0.1:44208/mixed/v2/projects/<id>/connections.
//! GET /v2/connections (boot-link org candidates) always answers an empty list, so
//! boot linking records the empty-state first. Logs contain only method, path (without
//! the profile prefix), and whether the expected bearer was supplied. No header values
//! or bodies are logged.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

const ADDRESS: &str = "127.0.0.1:44208";
const EXPECTED_BEARER: &str = "Bearer synthetic-platform-token";
const MAX_HEADER_BYTES: usize = 64 * 1024;

const ACTIVE_JIRA: &str = r#"{"id":"11111111-1111-4111-8111-111111111111","integrationId":"jira","status":"active","connectedByUserId":null,"connectedAt":"2026-12-01T00:00:00.000Z","createdAt":"2026-12-01T00:00:00.000Z","accountLabel":"acme.atlassian.net","resourceId":null}"#;
const SECOND_JIRA: &str = r#"{"id":"22222222-2222-4222-8222-222222222222","integrationId":"jira","status":"active","connectedByUserId":null,"connectedAt":"2026-12-02T00:00:00.000Z","createdAt":"2026-12-02T00:00:00.000Z","accountLabel":"beta.atlassian.net","resourceId":null}"#;
const REAUTH_JIRA: &str = r#"{"id":"33333333-3333-4333-8333-333333333333","integrationId":"jira","status":"needs_reauth","connectedByUserId":null,"connectedAt":"2026-11-01T00:00:00.000Z","createdAt":"2026-11-01T00:00:00.000Z","accountLabel":"old.atlassian.net","resourceId":null}"#;
const ACTIVE_GITHUB: &str = r#"{"id":"44444444-4444-4444-8444-444444444444","integrationId":"github","status":"active","connectedByUserId":null,"connectedAt":"2026-12-01T00:00:00.000Z","createdAt":"2026-12-01T00:00:00.000Z","accountLabel":"acme","resourceId":null}"#;

struct Request {
    method: String,
    target: String,
    bearer_matches: bool,
}

fn json_quote(text: &str) -> String {
    let mut output = String::from("\"");
    for character in text.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            character if character.is_control() => {
                output.push_str(&format!("\\u{:04x}", character as u32));
            }
            character => output.push(character),
        }
    }
    output.push('"');
    output
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Request> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    let boundary = loop {
        let count = stream.read(&mut chunk)?;
        if count == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "request ended before headers",
            ));
        }
        bytes.extend_from_slice(&chunk[..count]);
        if bytes.len() > MAX_HEADER_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "request headers too large",
            ));
        }
        if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let header = String::from_utf8_lossy(&bytes[..boundary - 4]);
    let mut lines = header.split("\r\n");
    let mut request_line = lines.next().unwrap_or("").split_whitespace();
    let method = request_line.next().unwrap_or("").to_owned();
    let target = request_line.next().unwrap_or("").to_owned();
    let bearer_matches = lines
        .filter_map(|line| line.split_once(':'))
        .any(|(name, value)| {
            name.eq_ignore_ascii_case("authorization") && value.trim() == EXPECTED_BEARER
        });
    if method.is_empty() || target.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid request line",
        ));
    }
    Ok(Request {
        method,
        target,
        bearer_matches,
    })
}

fn response(stream: &mut TcpStream, status: &str, body: &str) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body.as_bytes())
}

/// The project connection list for a profile, as the platform answers it.
fn project_connections(stream: &mut TcpStream, profile: &str) -> std::io::Result<()> {
    let list = |items: &[&str]| format!("{{\"connections\":[{}]}}", items.join(","));
    match profile {
        "empty" => response(stream, "200 OK", &list(&[])),
        "active" => response(stream, "200 OK", &list(&[ACTIVE_JIRA])),
        "mixed" => response(
            stream,
            "200 OK",
            &list(&[ACTIVE_GITHUB, REAUTH_JIRA, ACTIVE_JIRA, SECOND_JIRA]),
        ),
        "not-connected" => response(stream, "200 OK", &list(&[REAUTH_JIRA, ACTIVE_GITHUB])),
        "unauthorized" => response(stream, "401 Unauthorized", r#"{"error":"unauthorized"}"#),
        "upstream-failure" => response(stream, "503 Service Unavailable", r#"{"error":"down"}"#),
        "malformed-json" => response(stream, "200 OK", r#"{"connections":"not-a-list"}"#),
        _ => response(stream, "404 Not Found", r#"{"error":"unknown_profile"}"#),
    }
}

fn handle(mut stream: TcpStream, log: &Arc<Mutex<std::fs::File>>) -> std::io::Result<()> {
    let request = read_request(&mut stream)?;
    let path = request.target.split('?').next().unwrap_or("");
    if path == "/health" {
        return response(&mut stream, "200 OK", r#"{"ok":true}"#);
    }
    let (profile, rest) = path
        .strip_prefix('/')
        .and_then(|tail| tail.split_once('/'))
        .map_or(("", path), |(profile, tail)| (profile, tail));
    let rest_path = format!("/{rest}");
    let row = format!(
        "{{\"method\":{},\"path\":{},\"profile\":{},\"bearer_present\":{}}}\n",
        json_quote(&request.method),
        json_quote(&rest_path),
        json_quote(profile),
        request.bearer_matches,
    );
    log.lock()
        .map_err(|_| std::io::Error::other("request log mutex poisoned"))?
        .write_all(row.as_bytes())?;
    match (request.method.as_str(), rest_path.as_str()) {
        ("GET", "/v2/connections") => response(&mut stream, "200 OK", r#"{"connections":[]}"#),
        ("GET", p) if p.starts_with("/v2/projects/") && p.ends_with("/connections") => {
            project_connections(&mut stream, profile)
        }
        _ => response(&mut stream, "404 Not Found", r#"{"error":"not_found"}"#),
    }
}

fn main() -> std::io::Result<()> {
    let log_path = std::env::args()
        .nth(1)
        .ok_or_else(|| std::io::Error::other("usage: jira-platform-connect-fixture LOG"))?;
    let log = Arc::new(Mutex::new(
        OpenOptions::new().create(true).append(true).open(log_path)?,
    ));
    let listener = TcpListener::bind(ADDRESS)?;
    for stream in listener.incoming() {
        let stream = stream?;
        let log = Arc::clone(&log);
        thread::spawn(move || {
            let _ = handle(stream, &log);
        });
    }
    Ok(())
}
