//! Loopback-only Mastra Platform stub for the connect-tools oracle. Bind is fixed at 127.0.0.1:44205.
//! Answers the two GETs the original Platform client makes for connect-tools with an empty project:
//! `/v2/projects/{id}/connections` → `{"connections":[]}` and `/v2/integrations` → `{"integrations":[]}`.
//! GET /health is readiness-only and omitted from the JSONL request log. The log holds only method,
//! path (no query), and whether the expected synthetic bearer token was sent; no header values or bodies.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

const ADDRESS: &str = "127.0.0.1:44205";
const EXPECTED_AUTHORIZATION: &str = "Bearer synthetic-platform-token";
const MAX_HEADER_BYTES: usize = 64 * 1024;

struct Fixture {
    log: Mutex<std::fs::File>,
}

struct Request {
    method: String,
    target: String,
    authorization_matches: bool,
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
    if method.is_empty() || target.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid request line",
        ));
    }
    let authorization_matches =
        lines
            .filter_map(|line| line.split_once(':'))
            .any(|(name, value)| {
                name.eq_ignore_ascii_case("authorization") && value.trim() == EXPECTED_AUTHORIZATION
            });
    Ok(Request {
        method,
        target,
        authorization_matches,
    })
}

fn json_response(stream: &mut TcpStream, status: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

fn log_request(log: &Mutex<std::fs::File>, request: &Request, path: &str) -> std::io::Result<()> {
    let row = format!(
        "{{\"method\":\"{}\",\"path\":\"{}\",\"authorization_present\":{}}}\n",
        request.method, path, request.authorization_matches,
    );
    log.lock()
        .map_err(|_| std::io::Error::other("request log mutex poisoned"))?
        .write_all(row.as_bytes())
}

fn route(stream: &mut TcpStream, request: Request, fixture: &Fixture) -> std::io::Result<()> {
    if request.method == "GET" && request.target == "/health" {
        return json_response(stream, "200 OK", b"{\"ok\":true}");
    }
    let path = request.target.split('?').next().unwrap_or("");
    log_request(&fixture.log, &request, path)?;
    if request.method != "GET" {
        return json_response(stream, "405 Method Not Allowed", br#"{"error":"GET only"}"#);
    }
    let connections = path
        .strip_prefix("/v2/projects/")
        .and_then(|rest| rest.strip_suffix("/connections"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'));
    if connections {
        json_response(stream, "200 OK", br#"{"connections":[]}"#)
    } else if path == "/v2/integrations" {
        json_response(stream, "200 OK", br#"{"integrations":[]}"#)
    } else {
        json_response(
            stream,
            "404 Not Found",
            br#"{"error":"unknown fixture path"}"#,
        )
    }
}

fn serve(mut stream: TcpStream, fixture: Arc<Fixture>) {
    if let Ok(request) = read_request(&mut stream)
        && let Err(error) = route(&mut stream, request, &fixture)
    {
        eprintln!("Platform connect fixture response failed: {error}");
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
    eprintln!("Platform connect fixture ready at {ADDRESS}; GET /health is not logged");
    for accepted in listener.incoming() {
        match accepted {
            Ok(stream) => {
                let shared = Arc::clone(&fixture);
                if let Err(error) = thread::Builder::new()
                    .name("platform-connect-fixture-request".to_owned())
                    .spawn(move || serve(stream, shared))
                {
                    eprintln!("Platform connect fixture worker failed: {error}");
                }
            }
            Err(error) => eprintln!("Platform connect fixture accept failed: {error}"),
        }
    }
    Ok(())
}
