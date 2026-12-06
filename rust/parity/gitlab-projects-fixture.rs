//! Loopback-only GitLab projects oracle. Bind is fixed at 127.0.0.1:43935.
//! Select a response profile with the base URL path prefix, for example
//! http://127.0.0.1:43935/projects/paginated; the SDK appends /api/v4/projects.
//! GET /health is readiness-only and omitted from the JSONL request log.
//! Each logged row contains method, full request-target (including query), and
//! whether private-token matched the fixed synthetic token. No header values
//! or request bodies are logged.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

const ADDRESS: &str = "127.0.0.1:43935";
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
        "{{\"method\":{},\"path\":{},\"private_token_matches\":{}}}\n",
        json_quote(&request.method),
        json_quote(&request.target),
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

fn project_json(id: u32) -> String {
    format!(
        "{{\"id\":{id},\"name\":\"fixture-project-{id}\",\"path_with_namespace\":\"fixture-group/project-{id}\",\"web_url\":\"http://gitlab.invalid/fixture-group/project-{id}\",\"default_branch\":\"main\"}}"
    )
}

fn project_page(page: u32) -> String {
    let projects = match page {
        1 => (1..=100).map(project_json).collect::<Vec<_>>(),
        2 => [100, 101].into_iter().map(project_json).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    format!("[{}]", projects.join(","))
}

fn page_number(target: &str) -> Option<u32> {
    target
        .split_once('?')?
        .1
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find_map(|(key, value)| (key == "page").then(|| value.parse::<u32>().ok()).flatten())
}

fn profile_response(stream: &mut TcpStream, profile: &str, target: &str) -> std::io::Result<()> {
    match profile {
        "empty" => response(stream, "200 OK", "application/json", b"[]"),
        "paginated" => match page_number(target) {
            Some(page @ 1..=2) => response(
                stream,
                "200 OK",
                "application/json",
                project_page(page).as_bytes(),
            ),
            _ => response(
                stream,
                "400 Bad Request",
                "application/json",
                br#"{"message":"page must be 1 or 2"}"#,
            ),
        },
        "forbidden" => response(
            stream,
            "403 Forbidden",
            "application/json",
            br#"{"message":"forbidden"}"#,
        ),
        "skip-409" => response(
            stream,
            "409 Conflict",
            "application/json",
            br#"{"message":"fixture project listing conflict"}"#,
        ),
        "detail-503" => response(
            stream,
            "503 Service Unavailable",
            "application/json",
            br#"{"message":"fixture project listing unavailable"}"#,
        ),
        "malformed-json" => response(stream, "200 OK", "application/json", b"{malformed-json"),
        "malformed-shape" => response(
            stream,
            "200 OK",
            "application/json",
            br#"{"id":17,"name":"not-an-array"}"#,
        ),
        _ => response(
            stream,
            "404 Not Found",
            "text/plain",
            b"unknown GitLab projects fixture profile",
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
    let path = request.target.split('?').next().map_or("", |value| value);
    let route_path = path.strip_suffix("/api/v4/projects").unwrap_or("");
    let profile = route_path.strip_prefix("/projects/").unwrap_or("");
    if profile.is_empty() || profile.contains('/') {
        return response(
            stream,
            "404 Not Found",
            "text/plain",
            b"unknown GitLab projects fixture profile",
        );
    }
    profile_response(stream, profile, &request.target)
}

fn serve(mut stream: TcpStream, fixture: Arc<Fixture>) {
    if let Ok(request) = read_request(&mut stream) {
        if let Err(error) = route(&mut stream, request, &fixture) {
            eprintln!("GitLab projects fixture response failed: {error}");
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
    eprintln!("GitLab projects fixture ready at {ADDRESS}; GET /health is not logged");
    listener.incoming().for_each(|accepted| match accepted {
        Ok(stream) => {
            let shared = Arc::clone(&fixture);
            if let Err(error) = thread::Builder::new()
                .name("gitlab-projects-fixture-request".to_owned())
                .spawn(move || serve(stream, shared))
            {
                eprintln!("GitLab projects fixture worker failed: {error}");
            }
        }
        Err(error) => eprintln!("GitLab projects fixture accept failed: {error}"),
    });
    Ok(())
}
