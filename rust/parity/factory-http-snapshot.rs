//! Cache validators for Factory card snapshots (`routes/board-snapshot.js`).

use std::io::{self, Write as _};

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use flate2::{Compression, write::GzEncoder};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::factory_health::add_cors;

pub(super) fn digest(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(bytes))
}

/// The oracle separately names the card array and the remaining object.
pub(super) fn work_items(
    cards: Vec<Value>,
    total: Option<usize>,
    headers: &HeaderMap,
) -> io::Result<Response> {
    let mut body = card_array_body(cards);
    let start = "{\"workItems\":".len();
    let array_hash = digest(&body.as_bytes()[start..]);
    let rest_hash = if let Some(total) = total {
        use std::fmt::Write as _;
        body.push(',');
        let rest_start = body.len();
        write!(body, "\"total\":{total}}}").map_err(io::Error::other)?;
        let mut hasher = Sha256::new();
        hasher.update(b"{");
        hasher.update(&body.as_bytes()[rest_start..]);
        URL_SAFE_NO_PAD.encode(hasher.finalize())
    } else {
        body.push('}');
        digest(b"{}")
    };
    respond(body, &format!("W/\"{array_hash}.{rest_hash}\""), headers)
}

pub(super) fn uncached_board(
    cards: Vec<Value>,
    id: &str,
    headers: &HeaderMap,
) -> io::Result<Response> {
    let mut body = card_array_body(cards);
    body.push('}');
    respond(body, &format!("W/\"{id}.{}\"", digest(b"{}")), headers)
}

fn card_array_body(cards: Vec<Value>) -> String {
    let mut body = String::from("{\"workItems\":");
    write_js_value(&Value::Array(cards), &mut body);
    body
}

pub(super) fn hashed(body: String, headers: &HeaderMap) -> io::Result<Response> {
    let hash = digest(body.as_bytes());
    respond(body, &format!("W/\"{hash}\""), headers)
}

fn respond(body: String, validator: &str, request: &HeaderMap) -> io::Result<Response> {
    let validator_header = HeaderValue::from_str(validator).map_err(io::Error::other)?;
    let validator = bare_tag(validator);
    let unchanged = request
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|tag| tag.trim() == "*" || bare_tag(tag) == validator);
    let mut response = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let gzip = request
            .get_all(header::ACCEPT_ENCODING)
            .iter()
            .any(|value| accepts_gzip(value.as_bytes()));
        let mut response = if gzip {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(body.as_bytes())?;
            let mut encoded = encoder.finish()?.into_response();
            encoded
                .headers_mut()
                .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            encoded
        } else {
            body.into_bytes().into_response()
        };
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json; charset=UTF-8"),
        );
        response
    };
    let headers = response.headers_mut();
    add_cors(request, headers);
    headers.insert(header::ETAG, validator_header);
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-cache"),
    );
    headers.insert(
        header::VARY,
        HeaderValue::from_static("Accept-Encoding, Origin"),
    );
    Ok(response)
}

fn bare_tag(tag: &str) -> &str {
    let tag = tag.trim();
    tag.strip_prefix("W/").unwrap_or(tag)
}

// Matches the vendor's case-sensitive /\bgzip\b/, including the case `gzip;q=0`.
fn accepts_gzip(value: &[u8]) -> bool {
    value
        .split(|byte| !(byte.is_ascii_alphanumeric() || *byte == b'_'))
        .any(|word| word == b"gzip")
}

/// `JSON.stringify` order: canonical array-index keys first, then ordinary insertion order.
pub(super) fn write_js_object(map: &Map<String, Value>, out: &mut String) {
    let mut indices: Vec<_> = map
        .iter()
        .filter_map(|(key, value)| array_index(key).map(|index| (index, key, value)))
        .collect();
    indices.sort_unstable_by_key(|&(index, _, _)| index);
    out.push('{');
    let mut first = true;
    for (key, value) in indices
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(map.iter().filter(|(key, _)| array_index(key).is_none()))
    {
        if !first {
            out.push(',');
        }
        first = false;
        write_js_string(key, out);
        out.push(':');
        write_js_value(value, out);
    }
    out.push('}');
}

fn array_index(key: &str) -> Option<u32> {
    let first = *key.as_bytes().first()?;
    if key == "0" {
        return Some(0);
    }
    if !matches!(first, b'1'..=b'9') || key.len() > 10 {
        return None;
    }
    key.parse().ok().filter(|index| *index != u32::MAX)
}

// Input nesting is bounded by the JSON deserializer; these projections add fixed envelopes.
fn write_js_value(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => match number.as_f64().filter(|value| value.is_finite()) {
            Some(value) => out.push_str(ryu_js::Buffer::new().format_finite(value)),
            None => out.push_str("null"),
        },
        Value::String(text) => write_js_string(text, out),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_js_value(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => write_js_object(map, out),
    }
}

fn write_js_string(text: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch < ' ' => {
                let byte = ch as usize;
                out.push_str("\\u00");
                out.push(char::from(HEX[byte >> 4]));
                out.push(char::from(HEX[byte & 0xf]));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}
