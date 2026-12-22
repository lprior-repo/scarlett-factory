use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use crate::json::{JsonValue, parse_json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequestSpec {
    pub name: String,
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpRequestSpec {
    pub fn from_jsonl_line(line: &str) -> Result<Self, String> {
        let value = parse_json(line)?;
        let obj = value
            .as_object()
            .ok_or_else(|| "input JSONL line must be a JSON object".to_string())?;
        let name = obj
            .get("name")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "missing string field 'name'".to_string())?
            .to_string();
        let method = obj
            .get("method")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "missing string field 'method'".to_string())?
            .to_string();
        let path = obj
            .get("path")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "missing string field 'path'".to_string())?
            .to_string();
        let mut headers = BTreeMap::new();
        if let Some(hdr_val) = obj.get("headers")
            && let Some(hdr_map) = hdr_val.as_object()
        {
            for (k, v) in hdr_map {
                let v_str = match v {
                    JsonValue::String(s) => s.clone(),
                    other => other.to_canonical_string(),
                };
                headers.insert(k.clone(), v_str);
            }
        }
        let body = match obj.get("body") {
            None | Some(JsonValue::Null) => None,
            Some(JsonValue::String(s)) if s.is_empty() => None,
            Some(JsonValue::String(s)) => Some(s.clone()),
            Some(other) => Some(other.to_canonical_string()),
        };
        Ok(Self {
            name,
            method,
            path,
            headers,
            body,
        })
    }
}

pub fn send_request(
    host: &str,
    port: u16,
    req: &HttpRequestSpec,
    timeout: Duration,
) -> Result<HttpResponse, String> {
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .map_err(|err| format!("invalid address {host}:{port}: {err}"))?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|err| format!("connect to {addr} failed: {err}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| format!("set_read_timeout failed: {err}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|err| format!("set_write_timeout failed: {err}"))?;

    let mut wire = String::new();
    wire.push_str(&format!("{} {} HTTP/1.1\r\n", req.method, req.path));
    let has_host = req.headers.keys().any(|k| k.eq_ignore_ascii_case("host"));
    if !has_host {
        wire.push_str(&format!("Host: {host}:{port}\r\n"));
    }
    let has_connection = req
        .headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("connection"));
    if !has_connection {
        wire.push_str("Connection: close\r\n");
    }
    let has_content_length = req
        .headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("content-length"));
    for (k, v) in &req.headers {
        wire.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(body) = &req.body {
        if !has_content_length {
            wire.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        wire.push_str("\r\n");
        wire.push_str(body);
    } else {
        wire.push_str("\r\n");
    }

    stream
        .write_all(wire.as_bytes())
        .map_err(|err| format!("write request failed: {err}"))?;
    stream
        .flush()
        .map_err(|err| format!("flush request failed: {err}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|err| format!("read response failed: {err}"))?;

    parse_http_response(&raw, req.method.eq_ignore_ascii_case("HEAD"))
}

pub fn parse_http_response(raw: &[u8], is_head: bool) -> Result<HttpResponse, String> {
    let header_end = find_header_end(raw)
        .ok_or_else(|| "HTTP response missing header terminator".to_string())?;
    let header_bytes = &raw[..header_end];
    let body_raw = &raw[header_end + 4..];

    let header_text = std::str::from_utf8(header_bytes)
        .map_err(|err| format!("invalid utf-8 in HTTP headers: {err}"))?;
    let mut lines = header_text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "empty HTTP status line".to_string())?;
    let mut parts = status_line.split_whitespace();
    let _version = parts
        .next()
        .ok_or_else(|| format!("malformed status line: {status_line}"))?;
    let status_str = parts
        .next()
        .ok_or_else(|| format!("missing status code in: {status_line}"))?;
    let status = status_str
        .parse::<u16>()
        .map_err(|err| format!("invalid status code '{status_str}': {err}"))?;

    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let body = if is_head {
        Vec::new()
    } else if headers
        .get("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false)
    {
        decode_chunked_body(body_raw)?
    } else {
        body_raw.to_vec()
    };

    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn decode_chunked_body(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let crlf = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| "malformed chunked encoding: missing size CRLF".to_string())?;
        let size_line = std::str::from_utf8(&data[..crlf])
            .map_err(|err| format!("invalid chunk size utf-8: {err}"))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|err| format!("invalid chunk size '{size_hex}': {err}"))?;
        data = &data[crlf + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size + 2 {
            return Err("truncated chunked body".to_string());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
    Ok(out)
}

pub fn filter_headers(
    headers: &BTreeMap<String, String>,
    allowlist: &[String],
) -> BTreeMap<String, String> {
    let mut filtered = BTreeMap::new();
    for (k, v) in headers {
        let matched = allowlist.iter().any(|pattern| {
            if let Some(prefix) = pattern.strip_suffix('*') {
                k.starts_with(prefix)
            } else {
                k == pattern
            }
        });
        if matched {
            filtered.insert(k.clone(), v.clone());
        }
    }
    filtered
}

pub fn format_recorded_response(
    req: &HttpRequestSpec,
    resp: &HttpResponse,
    header_allowlist: &[String],
) -> JsonValue {
    let mut obj = BTreeMap::new();
    obj.insert("name".to_string(), JsonValue::String(req.name.clone()));
    obj.insert(
        "status".to_string(),
        JsonValue::Number(resp.status.to_string()),
    );
    let body_value = if req.method.eq_ignore_ascii_case("HEAD") || resp.body.is_empty() {
        JsonValue::Null
    } else {
        let body_str = String::from_utf8_lossy(&resp.body).into_owned();
        parse_json(&body_str).unwrap_or(JsonValue::String(body_str))
    };
    obj.insert("body".to_string(), body_value);

    let filtered = filter_headers(&resp.headers, header_allowlist);
    let mut hdr_obj = BTreeMap::new();
    for (k, v) in filtered {
        hdr_obj.insert(k, JsonValue::String(v));
    }
    obj.insert("headers".to_string(), JsonValue::Object(hdr_obj));
    JsonValue::Object(obj)
}

pub fn wait_for_health(host: &str, port: u16, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let probe = HttpRequestSpec {
        name: "health".to_string(),
        method: "GET".to_string(),
        path: "/health".to_string(),
        headers: BTreeMap::new(),
        body: None,
    };
    while Instant::now() < deadline {
        if let Ok(resp) = send_request(host, port, &probe, Duration::from_secs(1))
            && (200..300).contains(&resp.status)
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    Err(format!(
        "server on {host}:{port} did not become healthy within {}s",
        timeout.as_secs()
    ))
}
