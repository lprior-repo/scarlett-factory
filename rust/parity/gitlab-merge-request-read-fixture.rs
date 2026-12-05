//! Synthetic loopback GitLab merge-request read endpoint; binds only 127.0.0.1:43935.
//! Logs method, request-target, and exact synthetic-header matches without logging values.
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

const ADDRESS: &str = "127.0.0.1:43935";
const TOKEN: &str = "synthetic-gitlab-token";
const MAX_HEADER_BYTES: usize = 64 * 1024;

struct Fixture {
    log: Mutex<std::fs::File>,
}

struct Request {
    method: String,
    target: String,
    accept_json: bool,
    token_matches: bool,
}

fn json_quote(value: &str) -> String {
    let mut output = String::from("\"");
    value.chars().for_each(|character| match character {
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
    let mut file = log.lock().map_err(|_| std::io::Error::other("fixture log mutex poisoned"))?;
    writeln!(
        file,
        "{{\"method\":{},\"path\":{},\"accept_json\":{},\"private_token_matches\":{}}}",
        json_quote(&request.method),
        json_quote(&request.target),
        request.accept_json,
        request.token_matches
    )?;
    file.flush()
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Request> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 2048];
    while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
        let count = stream.read(&mut chunk)?;
        if count == 0 || bytes.len().saturating_add(count) > MAX_HEADER_BYTES {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid HTTP header size"));
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.split("\r\n");
    let first = lines.next().map_or("", |line| line);
    let mut fields = first.split_whitespace();
    let method = fields.next().map_or("", |field| field).to_owned();
    let target = fields.next().map_or("", |field| field).to_owned();
    let headers = lines
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    let (accept_json, token_matches) = headers.fold((false, false), |(accept, token), (name, value)| {
        (
            accept || (name == "accept" && value == "application/json"),
            token || (name == "private-token" && value == TOKEN),
        )
    });
    if method.is_empty() || target.is_empty() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid HTTP request line"));
    }
    Ok(Request { method, target, accept_json, token_matches })
}

fn response(stream: &mut TcpStream, status: &str, body: &[u8]) -> std::io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

fn merge_request_json() -> &'static [u8] {
    br#"{"iid":42,"title":"Synthetic merge request","web_url":"http://gitlab.invalid/acme-gl/alpha/-/merge_requests/42","author":{"id":501,"username":"synthetic-author","name":"Synthetic Author"},"assignees":[{"username":"synthetic-assignee"}],"reviewers":[{"username":"synthetic-reviewer"}],"target_branch":"main","source_branch":"feature/synthetic","description":"Synthetic merge request description.","created_at":"2026-01-02T03:04:05.000Z","updated_at":"2026-01-03T04:05:06.000Z","draft":true,"merged":false,"labels":["synthetic"]}"#
}

fn route(stream: &mut TcpStream, fixture: &Fixture) -> std::io::Result<()> {
    let request = read_request(stream)?;
    if request.target == "/health" && request.method == "GET" {
        return response(stream, "200 OK", br#"{"ready":true}"#);
    }
    log_request(&fixture.log, &request)?;
    if request.method != "GET" {
        return response(stream, "405 Method Not Allowed", br#"{"error":"method_not_allowed"}"#);
    }
    if request.target.ends_with("/api/v4/projects/6001/merge_requests/42") {
        return response(stream, "200 OK", merge_request_json());
    }
    if request.target.ends_with("/api/v4/projects/6001/merge_requests/404") {
        return response(stream, "404 Not Found", br#"{"message":"404 Merge Request Not Found"}"#);
    }
    response(stream, "404 Not Found", br#"{"message":"404 Not Found"}"#)
}

fn serve(mut stream: TcpStream, fixture: Arc<Fixture>) {
    if let Err(error) = route(&mut stream, &fixture) {
        eprintln!("fixture request failed: {error}");
    }
}

fn main() -> std::io::Result<()> {
    let log_path = std::env::args_os().nth(1).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "usage: fixture LOG_JSONL")
    })?;
    let log = OpenOptions::new().create(true).append(true).open(log_path)?;
    let fixture = Arc::new(Fixture { log: Mutex::new(log) });
    TcpListener::bind(ADDRESS)?.incoming().for_each(|accepted| match accepted {
        Ok(stream) => {
            let shared = Arc::clone(&fixture);
            if let Err(error) = thread::Builder::new()
                .name("gitlab-merge-request-fixture".to_owned())
                .spawn(move || serve(stream, shared))
            {
                eprintln!("merge request fixture worker failed: {error}");
            }
        }
        Err(error) => eprintln!("merge request fixture accept failed: {error}"),
    });
    Ok(())
}
