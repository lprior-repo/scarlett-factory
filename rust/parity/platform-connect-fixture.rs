//! Loopback-only Mastra Platform stub for the connect-tools oracle. Bind is fixed at 127.0.0.1:44207.
//! The two GETs the original Platform client makes for connect-tools are `/v2/projects/{id}/connections`
//! and `/v2/integrations`. The Factory's `x-mastra-project-id` header selects the scripted answer, so one
//! stub serves every case without restarts:
//! - `platform-fixture-project`: connections `[]`, catalog `[]` (the zero-connection success case).
//! - `platform-fixture-listed`: one connection, so the native path declines and the original answers.
//! - `platform-fixture-catalog-fail`: connections `[]`, catalog answers 500.
//! - `platform-fixture-unauthorized`, `-forbidden`, `-conflict`, `-server-error`, `-unsupported`: a Platform
//!   error status with the body that each mapping reads (`token expired`, a token-bearing detail to redact).
//! - `platform-fixture-bad-json`: a 200 with a non-JSON body. `-close`: the socket drops with no answer.
//! - `-hang`: connections answer only after 20s, past the Factory's 15s Platform timeout.
//! - `platform-fixture-mcp`: one active `fixturemcp` connection served by `/v2/connections/conn-mcp-1/mcp`, a
//!   JSON-RPC streamable-HTTP endpoint that needs its `mcp-session-id`; the catalog lists `fixturemcp` with `capabilities.mcp`.
//! GET /health is readiness-only and omitted from the JSONL request log. The log holds only method,
//! path (no query), and whether the expected synthetic bearer token was sent; no header values or bodies.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

const ADDRESS: &str = "127.0.0.1:44207";
const EXPECTED_AUTHORIZATION: &str = "Bearer synthetic-platform-token";
const MAX_HEADER_BYTES: usize = 64 * 1024;
const PROJECT_HEADER: &str = "x-mastra-project-id";
const HANG: std::time::Duration = std::time::Duration::from_secs(20);

const MCP_PATH: &str = "/v2/connections/conn-mcp-1/mcp";
const MCP_SESSION: &str = "synthetic-mcp-session";
const MAX_BODY_BYTES: usize = 64 * 1024;
const MCP_CONNECTIONS: &[u8] = br#"{"connections":[{"id":"conn-mcp-1","integrationId":"fixturemcp","status":"active","accountLabel":"Fixture account"}]}"#;
const MCP_CATALOG: &[u8] = br#"{"integrations":[{"id":"fixturemcp","displayName":"Fixture MCP","capabilities":{"mcp":true}}]}"#;
const MCP_TOOLS: &str = r#"[{"name":"lookup_item","description":"  Look up an item by id.  ","inputSchema":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"]}},{"name":"delete_item","description":"Delete an item permanently.","inputSchema":{"type":"object","properties":{"id":{"type":"string"}}}},{"name":"app_only_helper","description":"Used by the app UI only.","inputSchema":{"type":"object"},"_meta":{"ui":{"visibility":["app"]}}}]"#;

struct Fixture {
    log: Mutex<std::fs::File>,
}

struct Request {
    method: String,
    target: String,
    authorization_matches: bool,
    project: String,
    session: String,
    body: String,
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
    let header = String::from_utf8_lossy(&bytes[..boundary - 4]).into_owned();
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
    let headers: Vec<(&str, &str)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim(), value.trim()))
        .collect();
    let authorization_matches = headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("authorization") && *value == EXPECTED_AUTHORIZATION
    });
    let project = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(PROJECT_HEADER))
        .map_or_else(String::new, |(_, value)| (*value).to_owned());
    let session = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("mcp-session-id"))
        .map_or_else(String::new, |(_, value)| (*value).to_owned());
    let content_length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "request body too large",
        ));
    }
    while bytes.len() < boundary + content_length {
        let count = stream.read(&mut chunk)?;
        if count == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "request ended before body",
            ));
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    let body = String::from_utf8_lossy(&bytes[boundary..boundary + content_length]).into_owned();
    Ok(Request {
        method,
        target,
        authorization_matches,
        project,
        session,
        body,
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

fn rpc_response(stream: &mut TcpStream, session: Option<&str>, body: &[u8]) -> std::io::Result<()> {
    let session_header = session.map_or_else(String::new, |session| {
        format!("mcp-session-id: {session}\r\n")
    });
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{session_header}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
}

/// The JSON-RPC `id` of a request body, copied as written (the client sends numbers).
fn rpc_id(body: &str) -> &str {
    body.split_once(r#""id":"#)
        .and_then(|(_, rest)| rest.split([',', '}']).next())
        .map_or("0", str::trim)
}

fn mcp_answer(stream: &mut TcpStream, request: &Request) -> std::io::Result<()> {
    if request.method != "POST" {
        return json_response(
            stream,
            "405 Method Not Allowed",
            br#"{"error":"POST only"}"#,
        );
    }
    let id = rpc_id(&request.body);
    if request.body.contains(r#""method":"initialize""#) {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":"2025-06-18","capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"fixture-mcp","version":"1.0.0"}}}}}}"#
        );
        return rpc_response(stream, Some(MCP_SESSION), body.as_bytes());
    }
    if request
        .body
        .contains(r#""method":"notifications/initialized""#)
    {
        return write!(
            stream,
            "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    }
    if request.body.contains(r#""method":"tools/list""#) {
        if request.session != MCP_SESSION {
            return json_response(
                stream,
                "400 Bad Request",
                br#"{"error":"missing mcp-session-id"}"#,
            );
        }
        let body = format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"tools":{MCP_TOOLS}}}}}"#);
        return rpc_response(stream, None, body.as_bytes());
    }
    json_response(
        stream,
        "404 Not Found",
        br#"{"error":"unknown MCP method"}"#,
    )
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
    if path == MCP_PATH {
        return mcp_answer(stream, &request);
    }
    if request.method != "GET" {
        return json_response(stream, "405 Method Not Allowed", br#"{"error":"GET only"}"#);
    }
    let connections = path
        .strip_prefix("/v2/projects/")
        .and_then(|rest| rest.strip_suffix("/connections"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'));
    let project = request.project.as_str();
    if connections {
        connections_answer(stream, project)
    } else if path == "/v2/integrations" {
        if project == "platform-fixture-catalog-fail" {
            json_response(stream, "500 Internal Server Error", b"{}")
        } else {
            if project == "platform-fixture-mcp" {
                json_response(stream, "200 OK", MCP_CATALOG)
            } else {
                json_response(stream, "200 OK", br#"{"integrations":[]}"#)
            }
        }
    } else {
        json_response(
            stream,
            "404 Not Found",
            br#"{"error":"unknown fixture path"}"#,
        )
    }
}

fn connections_answer(stream: &mut TcpStream, project: &str) -> std::io::Result<()> {
    match project {
        "platform-fixture-listed" => json_response(
            stream,
            "200 OK",
            br#"{"connections":[{"id":"conn-fixture-1","integrationId":"github","status":"active"}]}"#,
        ),
        "platform-fixture-unauthorized" => json_response(
            stream,
            "401 Unauthorized",
            br#"{"error":{"message":"token expired"}}"#,
        ),
        "platform-fixture-forbidden" => json_response(
            stream,
            "403 Forbidden",
            br#"{"detail":"bad key synthetic-platform-token"}"#,
        ),
        "platform-fixture-conflict" => json_response(
            stream,
            "409 Conflict",
            br#"{"title":"Session pending"}"#,
        ),
        "platform-fixture-server-error" => {
            json_response(stream, "500 Internal Server Error", b"{}")
        }
        "platform-fixture-unsupported" => json_response(
            stream,
            "400 Bad Request",
            br#"{"code":"unsupported_credential_type"}"#,
        ),
        "platform-fixture-bad-json" => json_response(stream, "200 OK", b"<html>"),
        // The socket closes with no response, which the Factory sees as a transport failure.
        "platform-fixture-close" => Ok(()),
        "platform-fixture-hang" => {
            thread::sleep(HANG);
            json_response(stream, "200 OK", br#"{"connections":[]}"#)
        }
        "platform-fixture-mcp" => json_response(stream, "200 OK", MCP_CONNECTIONS),
        _ => json_response(stream, "200 OK", br#"{"connections":[]}"#),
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
