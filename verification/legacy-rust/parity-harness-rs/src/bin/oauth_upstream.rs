use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context, Result, bail, ensure};
use form_urlencoded::parse;
use serde_json::{Map, Value, json};

const OPENAI_ISSUER_HOST: &str = "auth.openai.com";
const ANTHROPIC_TOKEN_HOST: &str = "console.anthropic.com";
const HTTPS_PORT: u16 = 443;
const MAX_REQUEST_BODY: usize = 1_048_576;

const USER_CODE_PATH: &str = "/api/accounts/deviceauth/usercode";
const DEVICE_TOKEN_PATH: &str = "/api/accounts/deviceauth/token";
const OPENAI_TOKEN_PATH: &str = "/oauth/token";
const ANTHROPIC_TOKEN_PATH: &str = "/v1/oauth/token";

const ACCOUNT_JWT: &str = "eyJhbGciOiJub25lIn0.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiYWNjdC0xIn0sImVtYWlsIjoidXNlckBleGFtcGxlLmNvbSJ9.sig";
const NO_ACCOUNT_ACCESS_JWT: &str = "eyJhbGciOiJub25lIn0.eyJzdWIiOiJuby1hY2NvdW50In0.sig";
const NO_ACCOUNT_ID_JWT: &str = "eyJhbGciOiJub25lIn0.eyJlbWFpbCI6Im90aGVyQGV4YW1wbGUuY29tIn0.sig";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum UpstreamMode {
    Device,
    Token,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RedirectRule {
    source_host: String,
    source_port: u16,
    target_host: String,
    target_port: u16,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ResolvedTarget {
    host: String,
    port: u16,
    servername: String,
    redirected: bool,
}

#[derive(Clone, Debug, Default)]
struct HostRedirector {
    rules: Vec<RedirectRule>,
}

impl HostRedirector {
    fn from_env() -> Self {
        let mut rules = Vec::new();
        if let Ok(port_str) = std::env::var("OPENAI_AUTH_TLS_PORT")
            && let Ok(port) = port_str.parse::<u16>()
        {
            rules.push(RedirectRule {
                source_host: OPENAI_ISSUER_HOST.to_owned(),
                source_port: HTTPS_PORT,
                target_host: "127.0.0.1".to_owned(),
                target_port: port,
            });
        }
        if let Ok(port_str) = std::env::var("CONSOLE_TLS_PORT")
            && let Ok(port) = port_str.parse::<u16>()
        {
            rules.push(RedirectRule {
                source_host: ANTHROPIC_TOKEN_HOST.to_owned(),
                source_port: HTTPS_PORT,
                target_host: "127.0.0.1".to_owned(),
                target_port: port,
            });
        }
        Self { rules }
    }

    #[cfg(test)]
    fn with_ports(openai_port: Option<u16>, anthropic_port: Option<u16>) -> Self {
        let mut rules = Vec::new();
        if let Some(port) = openai_port {
            rules.push(RedirectRule {
                source_host: OPENAI_ISSUER_HOST.to_owned(),
                source_port: HTTPS_PORT,
                target_host: "127.0.0.1".to_owned(),
                target_port: port,
            });
        }
        if let Some(port) = anthropic_port {
            rules.push(RedirectRule {
                source_host: ANTHROPIC_TOKEN_HOST.to_owned(),
                source_port: HTTPS_PORT,
                target_host: "127.0.0.1".to_owned(),
                target_port: port,
            });
        }
        Self { rules }
    }

    fn resolve(&self, host: &str, port: u16) -> ResolvedTarget {
        for rule in &self.rules {
            if rule.source_host == host && rule.source_port == port {
                return ResolvedTarget {
                    host: rule.target_host.clone(),
                    port: rule.target_port,
                    servername: host.to_owned(),
                    redirected: true,
                };
            }
        }
        ResolvedTarget {
            host: host.to_owned(),
            port,
            servername: host.to_owned(),
            redirected: false,
        }
    }
}

fn parse_device_body(raw: &str) -> Result<Value> {
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    let trimmed = raw.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return Ok(serde_json::from_str(trimmed)?);
    }
    let mut values = Map::new();
    for (key, value) in parse(raw.as_bytes()) {
        if !value.is_empty() && !values.contains_key(key.as_ref()) {
            values.insert(key.into_owned(), Value::String(value.into_owned()));
        }
    }
    Ok(Value::Object(values))
}

fn device_jwt_response(code: &str) -> Value {
    let (access, id) = if code == "noaccount-code" {
        (NO_ACCOUNT_ACCESS_JWT, NO_ACCOUNT_ID_JWT)
    } else {
        (ACCOUNT_JWT, ACCOUNT_JWT)
    };
    json!({
        "access_token": access,
        "refresh_token": "fake-refresh",
        "id_token": id,
        "expires_in": 3600
    })
}

fn device_response(
    path: &str,
    body: &Value,
    issued: usize,
    behaviours: &[String],
) -> Result<(u16, &'static str, String)> {
    if path == USER_CODE_PATH {
        let Some(behaviour) = behaviours.get(issued) else {
            bail!("device behavior list exhausted");
        };
        return Ok((
            200,
            "OK",
            json!({
                "device_auth_id": format!("dev-{behaviour}-{}", issued + 1),
                "user_code": "ABCD-1234",
                "interval": 60
            })
            .to_string(),
        ));
    }
    if path == DEVICE_TOKEN_PATH {
        let device_id = body["device_auth_id"].as_str().unwrap_or_default();
        let behaviour = device_id.split('-').nth(1).unwrap_or_default();
        let result = match behaviour {
            "drop" => return Ok((0, "", String::new())),
            "pending" => (403, "Forbidden", json!({})),
            "notfound" => (404, "Not Found", json!({})),
            "fail" => (500, "Internal Server Error", json!({})),
            "success" => (
                200,
                "OK",
                json!({"authorization_code": "good-code", "code_verifier": "verifier-fixed"}),
            ),
            "exchangebad" => (
                200,
                "OK",
                json!({"authorization_code": "bad-code", "code_verifier": "verifier-fixed"}),
            ),
            "missingfields" => (200, "OK", json!({"authorization_code": "good-code"})),
            "noaccount" => (
                200,
                "OK",
                json!({"authorization_code": "noaccount-code", "code_verifier": "verifier-fixed"}),
            ),
            _ => (404, "Not Found", json!({"error": "unknown_device"})),
        };
        return Ok((result.0, result.1, result.2.to_string()));
    }
    if path == OPENAI_TOKEN_PATH {
        let code = body["code"].as_str().unwrap_or_default();
        if !matches!(code, "good-code" | "noaccount-code") {
            return Ok((
                400,
                "Bad Request",
                json!({"error": "invalid_grant"}).to_string(),
            ));
        }
        return Ok((200, "OK", device_jwt_response(code).to_string()));
    }
    Ok((404, "Not Found", json!({"error": "not_found"}).to_string()))
}

fn token_response(path: &str, body: &str) -> Result<(u16, &'static str, String)> {
    if path != ANTHROPIC_TOKEN_PATH {
        return Ok((404, "Not Found", r#"{"error": "not_found"}"#.to_owned()));
    }
    let parsed: Value = serde_json::from_str(body)?;
    if parsed["code"]
        .as_str()
        .unwrap_or_default()
        .starts_with("bad-code")
    {
        return Ok((
            400,
            "Bad Request",
            r#"{"error": "invalid_grant"}"#.to_owned(),
        ));
    }
    Ok((
        200,
        "OK",
        r#"{"token_type": "bearer", "access_token": "fake-access", "refresh_token": "fake-refresh", "expires_in": 3600}"#.to_owned(),
    ))
}

struct SharedState {
    mode: UpstreamMode,
    log_path: String,
    behaviours: Vec<String>,
    lock: Mutex<()>,
}

impl SharedState {
    fn record_device_request(&self, path: &str, body: &Value) -> Result<usize> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| anyhow::anyhow!("upstream log mutex poisoned"))?;
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&self.log_path)?;
        let mut previous = String::new();
        file.read_to_string(&mut previous)?;
        let mut issued = 0;
        for line in previous.lines() {
            if !line.trim().is_empty()
                && serde_json::from_str::<Value>(line)?["path"] == USER_CODE_PATH
            {
                issued += 1;
            }
        }
        writeln!(file, "{}", json!({"body": body, "path": path}))?;
        Ok(issued)
    }

    fn record_token_request(&self, path: &str, body: &str) -> Result<()> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| anyhow::anyhow!("upstream log mutex poisoned"))?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)?;
        writeln!(file, "{}", json!({"path": path, "body": body}))?;
        Ok(())
    }

    fn handle_request(
        &self,
        method: &str,
        path: &str,
        body: &str,
    ) -> Result<(u16, &'static str, String)> {
        match self.mode {
            UpstreamMode::Device => {
                if method != "POST" {
                    bail!("unsupported fixture request method");
                }
                let parsed = parse_device_body(body)?;
                let issued = self.record_device_request(path, &parsed)?;
                device_response(path, &parsed, issued, &self.behaviours)
            }
            UpstreamMode::Token => {
                self.record_token_request(path, body)?;
                token_response(path, body)
            }
        }
    }
}

fn handle_http_connection(mut stream: TcpStream, state: &SharedState) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut fields = request_line.split_whitespace();
    let method = fields.next().context("missing request method")?;
    let path = fields.next().context("missing request path")?;
    let mut length = 0usize;
    loop {
        let mut header_line = String::new();
        let read = reader.read_line(&mut header_line)?;
        if read == 0 {
            break;
        }
        let trimmed = header_line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse()?;
        }
    }
    ensure!(length <= MAX_REQUEST_BODY, "fixture request too large");
    let mut bytes = vec![0u8; length];
    reader.read_exact(&mut bytes)?;
    let body = std::str::from_utf8(&bytes)?;
    let (status, reason, output) = state.handle_request(method, path, body)?;
    if status == 0 {
        return Ok(());
    }
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{output}",
        output.len()
    )?;
    stream.flush()?;
    Ok(())
}

fn serve_http(
    bind_addr: &str,
    state: Arc<SharedState>,
    max_requests: Option<usize>,
    ready_file: Option<&str>,
) -> Result<SocketAddr> {
    let listener = TcpListener::bind(bind_addr)?;
    let local_addr = listener.local_addr()?;
    if let Some(path) = ready_file {
        fs::write(path, format!("{local_addr}\n"))?;
    }
    let mut served = 0usize;
    for incoming in listener.incoming() {
        let stream = incoming?;
        let state = Arc::clone(&state);
        if max_requests.is_some() {
            let _ = handle_http_connection(stream, &state);
        } else {
            thread::spawn(move || {
                let _ = handle_http_connection(stream, &state);
            });
        }
        served += 1;
        if let Some(limit) = max_requests
            && served >= limit
        {
            break;
        }
    }
    Ok(local_addr)
}

fn run_tcp_forwarder(listen_addr: &str, target_host: &str, target_port: u16) -> Result<()> {
    let redirector = HostRedirector::from_env();
    let resolved = redirector.resolve(target_host, target_port);
    let target_addr = format!("{}:{}", resolved.host, resolved.port);
    let listener = TcpListener::bind(listen_addr)?;
    for incoming in listener.incoming() {
        let mut client = incoming?;
        let target_addr = target_addr.clone();
        thread::spawn(move || {
            if let Ok(mut upstream) = TcpStream::connect(&target_addr)
                && let (Ok(mut c_read), Ok(mut u_write)) =
                    (client.try_clone(), upstream.try_clone())
            {
                let handle = thread::spawn(move || {
                    let _ = std::io::copy(&mut c_read, &mut u_write);
                });
                let _ = std::io::copy(&mut upstream, &mut client);
                let _ = handle.join();
            }
        });
    }
    Ok(())
}

fn generate_throwaway_certs(tls_dir: &Path, host: &str) -> Result<()> {
    fs::create_dir_all(tls_dir)?;
    let ca_key = tls_dir.join("ca.key");
    let ca_pem = tls_dir.join("ca.pem");
    let server_key = tls_dir.join("server.key");
    let server_csr = tls_dir.join("server.csr");
    let server_pem = tls_dir.join("server.pem");
    let san_ext = tls_dir.join("san.ext");

    let status = Command::new("openssl")
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout"])
        .arg(&ca_key)
        .arg("-out")
        .arg(&ca_pem)
        .args(["-days", "2", "-subj", "/CN=Scarlett parity throwaway CA"])
        .status()
        .context("failed to invoke openssl for CA certificate")?;
    ensure!(status.success(), "openssl CA generation failed");

    let status = Command::new("openssl")
        .args(["req", "-newkey", "rsa:2048", "-nodes", "-keyout"])
        .arg(&server_key)
        .arg("-out")
        .arg(&server_csr)
        .args(["-subj", &format!("/CN={host}")])
        .status()
        .context("failed to invoke openssl for server CSR")?;
    ensure!(status.success(), "openssl CSR generation failed");

    fs::write(&san_ext, format!("subjectAltName=DNS:{host}\n"))?;

    let status = Command::new("openssl")
        .args(["x509", "-req", "-in"])
        .arg(&server_csr)
        .arg("-CA")
        .arg(&ca_pem)
        .arg("-CAkey")
        .arg(&ca_key)
        .arg("-CAcreateserial")
        .arg("-out")
        .arg(&server_pem)
        .args(["-days", "2", "-extfile"])
        .arg(&san_ext)
        .status()
        .context("failed to invoke openssl to sign server certificate")?;
    ensure!(
        status.success(),
        "openssl server certificate signing failed"
    );
    Ok(())
}

fn parse_mode(value: &str) -> Result<UpstreamMode> {
    match value {
        "device" | "oauth_device_fake" => Ok(UpstreamMode::Device),
        "token" | "oauth_token_fake" => Ok(UpstreamMode::Token),
        other => bail!("unknown oauth upstream mode: {other}"),
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(first) = args.next() else {
        bail!(
            "usage: oauth_upstream --mode device|token --listen ADDR --log PATH [--behaviours LIST] [--max-requests N] [--ready-file PATH] | --generate-certs DIR HOST | --forward LISTEN TARGET_HOST TARGET_PORT"
        );
    };
    if first == "--generate-certs" {
        let dir = args.next().context("missing tls directory")?;
        let host = args.next().context("missing certificate host")?;
        return generate_throwaway_certs(Path::new(&dir), &host);
    }
    if first == "--forward" {
        let listen = args.next().context("missing listen address")?;
        let target_host = args.next().context("missing target host")?;
        let target_port: u16 = args
            .next()
            .context("missing target port")?
            .parse()
            .context("invalid target port")?;
        return run_tcp_forwarder(&listen, &target_host, target_port);
    }

    let mut mode: Option<UpstreamMode> = None;
    let mut listen_addr = "127.0.0.1:4158".to_owned();
    let mut log_path: Option<String> = None;
    let mut behaviours_raw: Option<String> = None;
    let mut max_requests: Option<usize> = None;
    let mut ready_file: Option<String> = None;

    let mut pending = Some(first);
    while let Some(arg) = pending.take().or_else(|| args.next()) {
        match arg.as_str() {
            "--mode" => {
                let value = args.next().context("missing value for --mode")?;
                mode = Some(parse_mode(&value)?);
            }
            "--listen" => {
                listen_addr = args.next().context("missing value for --listen")?;
            }
            "--log" => {
                log_path = Some(args.next().context("missing value for --log")?);
            }
            "--behaviours" => {
                behaviours_raw = Some(args.next().context("missing value for --behaviours")?);
            }
            "--max-requests" => {
                let raw = args.next().context("missing value for --max-requests")?;
                max_requests = Some(raw.parse()?);
            }
            "--ready-file" => {
                ready_file = Some(args.next().context("missing value for --ready-file")?);
            }
            other => bail!("unknown option: {other}"),
        }
    }

    let mode = mode.context("missing --mode device|token")?;
    let log_path = log_path.context("missing --log PATH")?;
    let behaviours: Vec<String> = match mode {
        UpstreamMode::Device => {
            let raw = match behaviours_raw {
                Some(v) => v,
                None => std::env::var("SCARLETT_DEVICE_BEHAVIOURS")
                    .context("SCARLETT_DEVICE_BEHAVIOURS not set")?,
            };
            raw.split(',').map(str::to_owned).collect()
        }
        UpstreamMode::Token => Vec::new(),
    };
    let state = Arc::new(SharedState {
        mode,
        log_path,
        behaviours,
        lock: Mutex::new(()),
    });
    let _ = serve_http(&listen_addr, state, max_requests, ready_file.as_deref())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use serde_json::{Value, json};

    use super::{
        ACCOUNT_JWT, ANTHROPIC_TOKEN_HOST, ANTHROPIC_TOKEN_PATH, DEVICE_TOKEN_PATH, HostRedirector,
        NO_ACCOUNT_ACCESS_JWT, NO_ACCOUNT_ID_JWT, OPENAI_ISSUER_HOST, OPENAI_TOKEN_PATH,
        SharedState, USER_CODE_PATH, UpstreamMode, handle_http_connection,
    };

    fn send_http(
        addr: std::net::SocketAddr,
        path: &str,
        body: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut stream = TcpStream::connect(addr)?;
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )?;
        stream.flush()?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok(response)
    }

    fn parse_http_status_and_body(raw: &str) -> (u16, String) {
        let Some((head, body)) = raw.split_once("\r\n\r\n") else {
            return (0, String::new());
        };
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        (status, body.to_owned())
    }

    #[test]
    fn host_redirector_rewrites_openai_and_anthropic_ports_only() {
        let redirector = HostRedirector::with_ports(Some(4157), Some(4155));

        let openai = redirector.resolve(OPENAI_ISSUER_HOST, 443);
        assert!(openai.redirected);
        assert_eq!(openai.host, "127.0.0.1");
        assert_eq!(openai.port, 4157);
        assert_eq!(openai.servername, OPENAI_ISSUER_HOST);

        let anthropic = redirector.resolve(ANTHROPIC_TOKEN_HOST, 443);
        assert!(anthropic.redirected);
        assert_eq!(anthropic.host, "127.0.0.1");
        assert_eq!(anthropic.port, 4155);
        assert_eq!(anthropic.servername, ANTHROPIC_TOKEN_HOST);

        let non_tls = redirector.resolve(OPENAI_ISSUER_HOST, 80);
        assert!(!non_tls.redirected);
        assert_eq!(non_tls.host, OPENAI_ISSUER_HOST);
        assert_eq!(non_tls.port, 80);

        let other = redirector.resolve("example.com", 443);
        assert!(!other.redirected);
        assert_eq!(other.host, "example.com");
        assert_eq!(other.port, 443);
    }

    #[test]
    fn device_http_server_serves_all_behaviours_and_logs_requests()
    -> Result<(), Box<dyn std::error::Error>> {
        let log_path = std::env::temp_dir().join(format!(
            "oauth-upstream-device-{}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&log_path);
        let log_str = log_path.to_str().ok_or("non-utf8 temp path")?.to_owned();
        let state = Arc::new(SharedState {
            mode: UpstreamMode::Device,
            log_path: log_str,
            behaviours: vec![
                "pending".to_owned(),
                "success".to_owned(),
                "drop".to_owned(),
                "noaccount".to_owned(),
            ],
            lock: Mutex::new(()),
        });
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let server_state = Arc::clone(&state);
        let server = thread::spawn(move || {
            for stream in listener.incoming().take(10).flatten() {
                let _ = handle_http_connection(stream, &server_state);
            }
        });

        let (st, b) = parse_http_status_and_body(&send_http(addr, USER_CODE_PATH, "{}")?);
        assert_eq!(st, 200);
        let v: Value = serde_json::from_str(&b)?;
        assert_eq!(v["device_auth_id"], "dev-pending-1");

        let (st, _) = parse_http_status_and_body(&send_http(
            addr,
            DEVICE_TOKEN_PATH,
            &json!({"device_auth_id": "dev-pending-1"}).to_string(),
        )?);
        assert_eq!(st, 403);

        let (st, b) = parse_http_status_and_body(&send_http(addr, USER_CODE_PATH, "{}")?);
        assert_eq!(st, 200);
        let v: Value = serde_json::from_str(&b)?;
        assert_eq!(v["device_auth_id"], "dev-success-2");

        let (st, b) = parse_http_status_and_body(&send_http(
            addr,
            DEVICE_TOKEN_PATH,
            &json!({"device_auth_id": "dev-success-2"}).to_string(),
        )?);
        assert_eq!(st, 200);
        let v: Value = serde_json::from_str(&b)?;
        assert_eq!(v["authorization_code"], "good-code");

        let (st, b) = parse_http_status_and_body(&send_http(
            addr,
            OPENAI_TOKEN_PATH,
            "code=good-code&grant_type=authorization_code",
        )?);
        assert_eq!(st, 200);
        let v: Value = serde_json::from_str(&b)?;
        assert_eq!(v["access_token"], ACCOUNT_JWT);

        let (st, _) = parse_http_status_and_body(&send_http(addr, USER_CODE_PATH, "{}")?);
        assert_eq!(st, 200);

        let drop_raw = send_http(
            addr,
            DEVICE_TOKEN_PATH,
            &json!({"device_auth_id": "dev-drop-3"}).to_string(),
        )?;
        assert!(drop_raw.is_empty());

        let (st, _) = parse_http_status_and_body(&send_http(addr, USER_CODE_PATH, "{}")?);
        assert_eq!(st, 200);

        let (st, b) =
            parse_http_status_and_body(&send_http(addr, OPENAI_TOKEN_PATH, "code=noaccount-code")?);
        assert_eq!(st, 200);
        let v: Value = serde_json::from_str(&b)?;
        assert_eq!(v["access_token"], NO_ACCOUNT_ACCESS_JWT);
        assert_eq!(v["id_token"], NO_ACCOUNT_ID_JWT);

        let (st, _) =
            parse_http_status_and_body(&send_http(addr, OPENAI_TOKEN_PATH, "code=bad-code")?);
        assert_eq!(st, 400);

        let _ = server.join();
        let logged = std::fs::read_to_string(&log_path)?;
        assert_eq!(logged.lines().count(), 10);
        std::fs::remove_file(&log_path)?;
        Ok(())
    }

    #[test]
    fn token_http_server_matches_anthropic_fixture_responses()
    -> Result<(), Box<dyn std::error::Error>> {
        let log_path =
            std::env::temp_dir().join(format!("oauth-upstream-token-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&log_path);
        let log_str = log_path.to_str().ok_or("non-utf8 temp path")?.to_owned();
        let state = Arc::new(SharedState {
            mode: UpstreamMode::Token,
            log_path: log_str,
            behaviours: Vec::new(),
            lock: Mutex::new(()),
        });
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let server_state = Arc::clone(&state);
        let server = thread::spawn(move || {
            for stream in listener.incoming().take(3).flatten() {
                let _ = handle_http_connection(stream, &server_state);
            }
        });

        let (st, b) = parse_http_status_and_body(&send_http(
            addr,
            ANTHROPIC_TOKEN_PATH,
            r#"{"code":"bad-code-1"}"#,
        )?);
        assert_eq!(st, 400);
        let v: Value = serde_json::from_str(&b)?;
        assert_eq!(v["error"], "invalid_grant");

        let (st, b) = parse_http_status_and_body(&send_http(
            addr,
            ANTHROPIC_TOKEN_PATH,
            r#"{"code":"good-code"}"#,
        )?);
        assert_eq!(st, 200);
        let v: Value = serde_json::from_str(&b)?;
        assert_eq!(v["access_token"], "fake-access");
        assert_eq!(v["refresh_token"], "fake-refresh");

        let (st, _) = parse_http_status_and_body(&send_http(addr, "/other", "{}")?);
        assert_eq!(st, 404);

        let _ = server.join();
        let logged = std::fs::read_to_string(&log_path)?;
        assert_eq!(logged.lines().count(), 3);
        std::fs::remove_file(&log_path)?;
        Ok(())
    }
}
