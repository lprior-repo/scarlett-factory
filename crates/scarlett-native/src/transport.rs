use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, PartialEq, Eq)]
pub struct LoopbackUrl {
    host: String,
    port: u16,
    origin: String,
    bearer_token: Option<String>,
}

impl std::fmt::Debug for LoopbackUrl {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LoopbackUrl")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("origin", &self.origin)
            .field("bearer_token", &self.bearer_token.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl LoopbackUrl {
    pub fn parse(input: &str) -> Result<Self, String> {
        let rest = input
            .strip_prefix("http://")
            .ok_or("Only plain HTTP loopback URLs are supported")?;
        if rest.contains('/') || rest.contains('?') || rest.contains('#') || rest.contains('@') {
            return Err("URL must contain only a loopback host and port".into());
        }
        let (host, port) = rest
            .rsplit_once(':')
            .ok_or("URL must include an explicit port")?;
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        let ip: IpAddr = host.parse().map_err(|_| "Host must be a numeric loopback IP")?;
        if !ip.is_loopback() {
            return Err("Only loopback addresses are allowed".into());
        }
        let port: u16 = port.parse().map_err(|_| "Invalid port")?;
        if port == 0 {
            return Err("Invalid port".into());
        }
        let authority = match ip {
            IpAddr::V4(_) => format!("{ip}:{port}"),
            IpAddr::V6(_) => format!("[{ip}]:{port}"),
        };
        Ok(Self {
            host: ip.to_string(),
            port,
            origin: format!("http://{authority}"),
            bearer_token: None,
        })
    }

    pub fn with_bearer_token(mut self, token: Option<String>) -> Result<Self, String> {
        self.bearer_token = token
            .map(|token| {
                let token = token.trim();
                if token.is_empty()
                    || token.len() > 4096
                    || !token.bytes().all(|byte| {
                        byte.is_ascii() && !byte.is_ascii_control() && byte != b' '
                    })
                {
                    Err("SCARLETT_NATIVE_BEARER_TOKEN must be nonempty printable ASCII without spaces")
                } else {
                    Ok(token.to_owned())
                }
            })
            .transpose()?;
        Ok(self)
    }

    pub fn get(&self, path: &str, native_flow: bool) -> Result<HttpResponse, String> {
        let request = self.request(path, native_flow)?;
        self.send(request)
    }

    fn request(&self, path: &str, native_flow: bool) -> Result<String, String> {
        validate_path(path)?;
        let mut request = format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nAccept: application/json\r\nConnection: close\r\n",
            self.origin.trim_start_matches("http://"),
            self.origin
        );
        if let Some(token) = &self.bearer_token {
            request.push_str("Authorization: Bearer ");
            request.push_str(token);
            request.push_str("\r\n");
        }
        if native_flow {
            request.push_str("Sec-Fetch-Site: same-origin\r\n");
        }
        request.push_str("\r\n");
        Ok(request)
    }

    fn send(&self, request: String) -> Result<HttpResponse, String> {
        let address = SocketAddr::new(self.host.parse().map_err(|_| "Invalid host")?, self.port);
        let addresses = (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(|error| error.to_string())?;
        if addresses.into_iter().ne(std::iter::once(address)) {
            return Err("Loopback address resolution changed".into());
        }
        let mut stream = TcpStream::connect_timeout(&address, IO_TIMEOUT).map_err(|error| error.to_string())?;
        stream.set_read_timeout(Some(IO_TIMEOUT)).map_err(|error| error.to_string())?;
        stream.set_write_timeout(Some(IO_TIMEOUT)).map_err(|error| error.to_string())?;
        stream.write_all(request.as_bytes()).map_err(|error| error.to_string())?;
        read_response(&mut stream)
    }
}

fn validate_path(path: &str) -> Result<(), String> {
    if !path.starts_with('/')
        || path.len() > 4096
        || path.contains("//")
        || path.contains("..")
        || !path.bytes().all(|byte| byte.is_ascii() && !byte.is_ascii_control() && byte != b' ')
    {
        return Err("Invalid request path".into());
    }
    Ok(())
}

fn read_response(stream: &mut TcpStream) -> Result<HttpResponse, String> {
    let mut bytes = Vec::with_capacity(8192);
    let mut buffer = [0_u8; 8192];
    let header_end = loop {
        if let Some(end) = find_bytes(&bytes, b"\r\n\r\n") {
            break end + 4;
        }
        if bytes.len() >= MAX_HEADER_BYTES {
            return Err("Response headers exceed the limit".into());
        }
        let count = stream.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 {
            return Err("Connection closed before response headers".into());
        }
        bytes.extend_from_slice(&buffer[..count]);
    };
    if header_end > MAX_HEADER_BYTES {
        return Err("Response headers exceed the limit".into());
    }
    let header = std::str::from_utf8(&bytes[..header_end]).map_err(|_| "Invalid response headers")?;
    let mut lines = header.split("\r\n");
    let status_line = lines.next().ok_or("Missing HTTP status")?;
    let mut status_parts = status_line.split_whitespace();
    let version = status_parts.next().ok_or("Missing HTTP version")?;
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err("Unsupported HTTP version".into());
    }
    let status: u16 = status_parts
        .next()
        .ok_or("Missing HTTP status")?
        .parse()
        .map_err(|_| "Invalid HTTP status")?;
    let mut content_length = None;
    let mut chunked = false;
    for line in lines.filter(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':').ok_or("Invalid response header")?;
        if name.eq_ignore_ascii_case("content-length") {
            if content_length.is_some() {
                return Err("Duplicate Content-Length".into());
            }
            content_length = Some(value.trim().parse::<usize>().map_err(|_| "Invalid Content-Length")?);
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if !value.trim().eq_ignore_ascii_case("chunked") {
                return Err("Unsupported Transfer-Encoding".into());
            }
            chunked = true;
        }
        if name.eq_ignore_ascii_case("location") && (300..400).contains(&status) {
            return Err("Redirects are not followed".into());
        }
    }
    if content_length.is_some() && chunked {
        return Err("Ambiguous response framing".into());
    }
    let mut body = bytes.split_off(header_end);
    if chunked {
        read_chunked(stream, &mut body)?;
    } else {
        let expected = content_length.ok_or("Response has no supported body framing")?;
        if expected > MAX_BODY_BYTES {
            return Err("Response body exceeds the limit".into());
        }
        while body.len() < expected {
            let count = stream.read(&mut buffer).map_err(|error| error.to_string())?;
            if count == 0 {
                return Err("Connection closed before response body".into());
            }
            body.extend_from_slice(&buffer[..count]);
            if body.len() > MAX_BODY_BYTES {
                return Err("Response body exceeds the limit".into());
            }
        }
        body.truncate(expected);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err("Response body exceeds the limit".into());
    }
    Ok(HttpResponse { status, body })
}

fn read_chunked(stream: &mut TcpStream, body: &mut Vec<u8>) -> Result<(), String> {
    let mut encoded = std::mem::take(body);
    let mut decoded = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let line_end = loop {
            if let Some(end) = find_bytes(&encoded, b"\r\n") {
                break end;
            }
            let count = stream.read(&mut buffer).map_err(|error| error.to_string())?;
            if count == 0 {
                return Err("Truncated chunk size".into());
            }
            encoded.extend_from_slice(&buffer[..count]);
            if encoded.len() > MAX_HEADER_BYTES {
                return Err("Chunk header exceeds the limit".into());
            }
        };
        let size_text = std::str::from_utf8(&encoded[..line_end]).map_err(|_| "Invalid chunk size")?;
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or(""), 16)
            .map_err(|_| "Invalid chunk size")?;
        encoded.drain(..line_end + 2);
        if size == 0 {
            *body = decoded;
            return Ok(());
        }
        if decoded.len().saturating_add(size) > MAX_BODY_BYTES {
            return Err("Response body exceeds the limit".into());
        }
        while encoded.len() < size + 2 {
            let count = stream.read(&mut buffer).map_err(|error| error.to_string())?;
            if count == 0 {
                return Err("Truncated chunk".into());
            }
            encoded.extend_from_slice(&buffer[..count]);
        }
        if &encoded[size..size + 2] != b"\r\n" {
            return Err("Invalid chunk ending".into());
        }
        decoded.extend_from_slice(&encoded[..size]);
        encoded.drain(..size + 2);
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

pub fn format_measure(measure: &crate::model::Measure) -> String {
    let mut output = String::new();
    match measure.value {
        Some(value) => {
            let _ = write!(output, "{value}");
        }
        None => output.push_str("No value"),
    }
    if let Some(previous) = measure.previous {
        let _ = write!(output, " (previous {previous})");
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_remote_credentials_paths_and_redirect_targets() {
        assert!(LoopbackUrl::parse("http://example.com:4111").is_err());
        assert!(LoopbackUrl::parse("http://localhost:4111").is_err());
        assert!(LoopbackUrl::parse("http://user@127.0.0.1:4111").is_err());
        assert!(LoopbackUrl::parse("https://127.0.0.1:4111").is_err());
        assert!(validate_path("/api/flow/p/runs/../other").is_err());
    }

    #[test]
    fn accepts_ipv4_and_ipv6_loopback() {
        assert!(LoopbackUrl::parse("http://127.0.0.1:4111").is_ok());
        assert!(LoopbackUrl::parse("http://[::1]:4111").is_ok());
    }

    #[test]
    fn bearer_token_is_sent_only_when_configured_and_never_debugged() {
        let url = LoopbackUrl::parse("http://127.0.0.1:4111").unwrap();
        let anonymous = url.request("/web/factory/projects", false).unwrap();
        assert!(!anonymous.contains("Authorization"));
        let authenticated = url
            .with_bearer_token(Some("fixture-token".into()))
            .unwrap();
        let request = authenticated.request("/web/factory/projects", false).unwrap();
        assert!(request.contains("Authorization: Bearer fixture-token\r\n"));
        let debug = format!("{authenticated:?}");
        assert!(!debug.contains("fixture-token"));
        assert!(debug.contains("[redacted]"));
        assert!(LoopbackUrl::parse("http://127.0.0.1:4111")
            .unwrap()
            .with_bearer_token(Some("bad\r\nX-Test: value".into()))
            .is_err());
    }
}
