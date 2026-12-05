//! Loopback-only GitLab status oracle. Bind is fixed at 127.0.0.1:43933.
//! Select a response profile with the base URL path prefix, for example
//! http://127.0.0.1:43933/success; the SDK appends /api/v4/user.
//! GET /health is readiness-only and omitted from the JSONL request log.
//! Logs contain only method, path, and whether the expected synthetic
//! private-token was supplied. No header values or request bodies are logged.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

const ADDRESS: &str = "127.0.0.1:43933";
const EXPECTED_TOKEN: &str = "synthetic-gitlab-token";
const MAX_HEADER_BYTES: usize = 64 * 1024;

struct Fixture {
    log: Mutex<std::fs::File>,
}

struct Request {
    method: String,
    target: String,
    private_token_matches: bool,
}

fn json_quote(text: &str) -> String {
    let mut output = String::from("\"");
    text.chars().for_each(|character| match character {
        '"' => output.push_str("\\\""),
        '\\' => output.push_str("\\\\"),
        '\n' => output.push_str("\\n"),
        '\r' => output.push_str("\\r"),
        '\t' => output.push_str("\\t"),
        character if character.is_control() => {
            output.push_str(&format!("\\u{:04x}", character as u32));
        }
        character => output.push(character),
    });
    output.push('"');
    output
}

fn log_request(log: &Mutex<std::fs::File>, request: &Request) -> std::io::Result<()> {
    let row = format!(
        "{{\"method\":{},\"path\":{},\"private_token_present\":{}}}\n",
        json_quote(&request.method),
        json_quote(request.target.split('?').next().map_or("", |path| path)),
        request.private_token_matches,
    );
    log.lock()
        .map_err(|_| std::io::Error::other("request log mutex poisoned"))?
        .write_all(row.as_bytes())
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
    let mut request_line = lines.next().map_or("", |line| line).split_whitespace();
    let method = request_line.next().map_or("", |part| part).to_owned();
    let target = request_line.next().map_or("", |part| part).to_owned();
    let private_token_matches =
        lines
            .filter_map(|line| line.split_once(':'))
            .any(|(name, value)| {
                name.eq_ignore_ascii_case("private-token") && value.trim() == EXPECTED_TOKEN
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
        private_token_matches,
    })
}

fn response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

fn profile_response(stream: &mut TcpStream, profile: &str) -> std::io::Result<()> {
    match profile {
        "success" => response(
            stream,
            "200 OK",
            "application/json",
            br#"{"id":17,"username":"fixture-user"}"#,
        ),
        "no-content" => response(stream, "204 No Content", "application/json", b""),
        "unauthorized" => response(
            stream,
            "401 Unauthorized",
            "application/json",
            br#"{"message":"unauthorized"}"#,
        ),
        "forbidden" => response(
            stream,
            "403 Forbidden",
            "application/json",
            br#"{"message":"forbidden"}"#,
        ),
        "upstream-failure" => response(
            stream,
            "503 Service Unavailable",
            "application/json",
            br#"{"message":"fixture upstream failure"}"#,
        ),
        "malformed-json" => response(stream, "200 OK", "application/json", b"{malformed-json"),
        _ => response(
            stream,
            "404 Not Found",
            "text/plain",
            b"unknown GitLab fixture profile",
        ),
    }
}

fn route(stream: &mut TcpStream, request: Request, fixture: &Fixture) -> std::io::Result<()> {
    if request.method == "GET" && request.target == "/health" {
        return response(stream, "200 OK", "text/plain", b"ready");
    }
    log_request(&fixture.log, &request)?;
    if request.method != "GET" {
        return response(stream, "405 Method Not Allowed", "text/plain", b"GET only");
    }
    let path = request.target.split('?').next().unwrap_or("");
    let profile = path
        .strip_suffix("/api/v4/user")
        .and_then(|prefix| prefix.strip_prefix('/'))
        .filter(|prefix| !prefix.contains('/'))
        .unwrap_or("");
    profile_response(stream, profile)
}

fn serve(mut stream: TcpStream, fixture: Arc<Fixture>) {
    if let Ok(request) = read_request(&mut stream) {
        if let Err(error) = route(&mut stream, request, &fixture) {
            eprintln!("GitLab fixture response failed: {error}");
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
    let fixture = Arc::new(Fixture {
        log: Mutex::new(OpenOptions::new().create(true).append(true).open(path)?),
    });
    let listener = TcpListener::bind(ADDRESS)?;
    eprintln!("GitLab status fixture ready at {ADDRESS}; GET /health is not logged");
    listener.incoming().for_each(|accepted| match accepted {
        Ok(stream) => {
            let shared = Arc::clone(&fixture);
            if let Err(error) = thread::Builder::new()
                .name("gitlab-status-fixture-request".to_owned())
                .spawn(move || serve(stream, shared))
            {
                eprintln!("GitLab fixture worker failed: {error}");
            }
        }
        Err(error) => eprintln!("GitLab fixture accept failed: {error}"),
    });
    Ok(())
}
