use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use crate::json::{JsonValue, parse_json, parse_jsonl};

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

pub fn http_get_ok(host: &str, port: u16, path: &str, timeout: Duration) -> bool {
    match http_request(host, port, "GET", path, &[], None, timeout) {
        Ok(resp) => (200..300).contains(&resp.status),
        Err(_) => false,
    }
}

pub fn http_request(
    host: &str,
    port: u16,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<HttpResponse, String> {
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .map_err(|e| format!("invalid socket address {host}:{port}: {e}"))?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("connect {addr} failed: {e}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| format!("set_read_timeout failed: {e}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| format!("set_write_timeout failed: {e}"))?;

    let mut req = Vec::new();
    let has_host = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host"));
    let has_conn = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("connection"));
    let has_cl = headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-length"));

    req.extend_from_slice(format!("{method} {path} HTTP/1.1\r\n").as_bytes());
    if !has_host {
        req.extend_from_slice(format!("Host: {host}:{port}\r\n").as_bytes());
    }
    if !has_conn {
        req.extend_from_slice(b"Connection: close\r\n");
    }
    for (k, v) in headers {
        if v.is_empty() {
            req.extend_from_slice(format!("{k}:\r\n").as_bytes());
        } else {
            req.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
        }
    }
    if let Some(payload) = body {
        if !has_cl {
            req.extend_from_slice(format!("Content-Length: {}\r\n", payload.len()).as_bytes());
        }
        req.extend_from_slice(b"\r\n");
        req.extend_from_slice(payload);
    } else {
        req.extend_from_slice(b"\r\n");
    }

    stream
        .write_all(&req)
        .map_err(|e| format!("write request failed: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("flush request failed: {e}"))?;

    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) && !raw.is_empty() =>
            {
                break;
            }
            Err(e) => return Err(format!("read response failed: {e}")),
        }
    }

    parse_http_response(&raw, method == "HEAD")
}

pub fn parse_http_response(raw: &[u8], is_head: bool) -> Result<HttpResponse, String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response: missing header terminator".to_string())?;
    let head_bytes = &raw[..split];
    let body_raw = &raw[split + 4..];

    let head_str = String::from_utf8_lossy(head_bytes);
    let mut lines = head_str.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "malformed HTTP response: empty status line".to_string())?;
    let mut parts = status_line.split_whitespace();
    let _version = parts
        .next()
        .ok_or_else(|| format!("malformed HTTP status line: {status_line}"))?;
    let status_code = parts
        .next()
        .ok_or_else(|| format!("missing HTTP status code: {status_line}"))?
        .parse::<u16>()
        .map_err(|e| format!("invalid HTTP status code in '{status_line}': {e}"))?;

    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let body = if is_head || status_code == 204 || status_code == 304 {
        Vec::new()
    } else if headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        decode_chunked(body_raw)?
    } else if let Some(cl) = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        body_raw[..body_raw.len().min(cl)].to_vec()
    } else {
        body_raw.to_vec()
    };

    Ok(HttpResponse {
        status: status_code,
        headers,
        body,
    })
}

fn decode_chunked(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < input.len() {
        let Some(rel_end) = input[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = String::from_utf8_lossy(&input[pos..pos + rel_end]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|e| format!("invalid chunk size '{size_hex}': {e}"))?;
        pos += rel_end + 2;
        if size == 0 {
            break;
        }
        let end = pos
            .checked_add(size)
            .ok_or_else(|| "chunk size overflow".to_string())?;
        if end > input.len() {
            out.extend_from_slice(&input[pos..]);
            break;
        }
        out.extend_from_slice(&input[pos..end]);
        pos = end;
        if input.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
    }
    Ok(out)
}

pub fn run_capture_controller_http_jsonl(
    jsonl_content: &str,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<JsonValue, String> {
    let base = format!("http://{host}:{port}");
    let specs = parse_jsonl(jsonl_content)?;
    let mut results = Vec::new();

    for spec in specs {
        let name = spec
            .get("name")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "request missing string 'name'".to_string())?;
        let method = spec
            .get("method")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| format!("request {name} missing string 'method'"))?;
        let path = spec
            .get("path")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| format!("request {name} missing string 'path'"))?;

        let mut req_headers = Vec::new();
        if let Some(entries) = spec.get("headers").and_then(JsonValue::as_object) {
            for (k, v) in entries {
                let raw_val = v.as_str().unwrap_or("");
                let val = if raw_val == "{{BASE}}" {
                    base.clone()
                } else {
                    raw_val.to_string()
                };
                req_headers.push((k.clone(), val));
            }
        }

        let body_bytes: Option<Vec<u8>> = if let Some(repeat) = spec.get("body_repeat") {
            let byte = repeat
                .get("byte")
                .and_then(JsonValue::as_u64)
                .filter(|b| *b <= 255)
                .ok_or_else(|| format!("request {name} has invalid body_repeat.byte"))?
                as u8;
            let len = repeat
                .get("length")
                .and_then(JsonValue::as_u64)
                .ok_or_else(|| format!("request {name} has invalid body_repeat.length"))?
                as usize;
            Some(vec![byte; len])
        } else if let Some(body_val) = spec.get("body") {
            let bytes = match body_val {
                JsonValue::String(s) => s.as_bytes().to_vec(),
                other => other.to_compact_string().into_bytes(),
            };
            Some(bytes)
        } else {
            None
        };

        if body_bytes.is_some() {
            let omit_ct = spec
                .get("omit_content_type")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            let has_ct = req_headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
            if !omit_ct && !has_ct {
                req_headers.push((
                    "Content-Type".to_string(),
                    "application/x-www-form-urlencoded".to_string(),
                ));
            }
        }

        let resp = http_request(
            host,
            port,
            method,
            path,
            &req_headers,
            body_bytes.as_deref(),
            timeout,
        )?;

        if let Some(expected) = spec.get("expect_status").and_then(JsonValue::as_u64) {
            if resp.status as u64 != expected {
                return Err(format!(
                    "Request {name} returned {}; expected {expected}.\n{}",
                    resp.status,
                    resp.body_text()
                ));
            }
            continue;
        }

        let allowed_keys = [
            "content-type",
            "vary",
            "access-control-allow-origin",
            "retry-after",
            "cache-control",
        ];
        let mut selected = BTreeMap::new();
        for key in allowed_keys {
            if let Some(val) = resp.header(key) {
                selected.insert(key.to_string(), val.to_string());
            }
        }

        let requested_header_keys: Vec<String> = spec
            .get("response_headers")
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(JsonValue::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_else(|| vec!["content-type".to_string(), "vary".to_string()]);

        let build_selected_headers = |extra_cors: bool| -> JsonValue {
            let mut entries = Vec::new();
            for key in &requested_header_keys {
                let val = selected
                    .get(key)
                    .map(|s| JsonValue::String(s.clone()))
                    .unwrap_or(JsonValue::Null);
                entries.push((key.clone(), val));
            }
            if extra_cors {
                let acao = selected
                    .get("access-control-allow-origin")
                    .map(|s| JsonValue::String(s.clone()))
                    .unwrap_or(JsonValue::Null);
                entries.push(("access-control-allow-origin".to_string(), acao));
            }
            JsonValue::Object(entries)
        };

        let content_type = selected.get("content-type").cloned();
        let is_json = content_type
            .as_deref()
            .is_some_and(|ct| ct.starts_with("application/json"));
        let body_text = resp.body_text();

        let mut row = JsonValue::object(vec![
            ("name", JsonValue::String(name.to_string())),
            ("status", JsonValue::Number(resp.status.to_string())),
        ]);

        let response_mode = spec.get("response").and_then(JsonValue::as_str);
        match response_mode {
            Some("capture") => {
                row.set_key(
                    "contentType",
                    content_type
                        .map(JsonValue::String)
                        .unwrap_or(JsonValue::Null),
                );
                row.set_key("bodyText", JsonValue::String(body_text.clone()));
                let parsed = parse_json(&body_text).unwrap_or(JsonValue::Null);
                row.set_key("body", parsed);
            }
            Some("headers") => {
                row.set_key("headers", build_selected_headers(false));
                let body_val = if is_json {
                    parse_json(&body_text)?
                } else {
                    JsonValue::String(body_text)
                };
                row.set_key("body", body_val);
            }
            Some("cors") => {
                row.set_key("headers", build_selected_headers(true));
                let body_val = if is_json {
                    parse_json(&body_text)?
                } else {
                    JsonValue::String(body_text)
                };
                row.set_key("body", body_val);
            }
            Some("body") => {
                let body_val = if is_json {
                    parse_json(&body_text)?
                } else {
                    JsonValue::String(body_text)
                };
                row.set_key("body", body_val);
            }
            _ => {
                row.set_key(
                    "contentType",
                    content_type
                        .map(JsonValue::String)
                        .unwrap_or(JsonValue::Null),
                );
                let body_val = if is_json {
                    parse_json(&body_text)?
                } else {
                    JsonValue::String(body_text.clone())
                };
                row.set_key("body", body_val);
                row.set_key(
                    "raw",
                    if is_json {
                        JsonValue::Null
                    } else {
                        JsonValue::String(body_text)
                    },
                );
            }
        }
        results.push(row);
    }

    Ok(JsonValue::Array(results))
}
