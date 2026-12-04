//! Cache validators for Factory card snapshots (`routes/board-snapshot.js`).

use std::io::{self, Write as _};
use std::sync::OnceLock;

use axum::body::Bytes;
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

pub(super) struct Snapshot {
    body: Bytes,
    validator: String,
    gzip: OnceLock<Bytes>,
}

impl Snapshot {
    fn new(body: String, validator: String) -> Self {
        Self {
            body: Bytes::from(body),
            validator,
            gzip: OnceLock::new(),
        }
    }

    pub(super) fn respond(&self, request: &HeaderMap) -> io::Result<Response> {
        self.respond_with(request, true)
    }

    fn respond_with(&self, request: &HeaderMap, gzip: bool) -> io::Result<Response> {
        let validator = HeaderValue::from_str(&self.validator).map_err(io::Error::other)?;
        let unchanged = request
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|tag| tag.trim() == "*" || bare_tag(tag) == bare_tag(&self.validator));
        let mut response = if unchanged {
            StatusCode::NOT_MODIFIED.into_response()
        } else {
            json_response(&self.body, Some(&self.gzip), gzip && wants_gzip(request))?
        };
        let headers = response.headers_mut();
        headers.insert(header::ETAG, validator);
        set_response_headers(headers, request, "private, no-cache", gzip);
        Ok(response)
    }
}

/// The oracle separately names the card array and the remaining object.
pub(super) fn work_items<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    total: Option<usize>,
    versioned: bool,
) -> Snapshot {
    let mut body = card_array_body(cards, versioned);
    let start = "{\"workItems\":".len();
    let array_hash = digest(&body.as_bytes()[start..]);
    let rest_hash = if let Some(total) = total {
        let rest = format!("{{\"total\":{total}}}");
        body.push(',');
        body.push_str(&rest[1..]);
        digest(rest.as_bytes())
    } else {
        body.push('}');
        digest(b"{}")
    };
    Snapshot::new(body, format!("W/\"{array_hash}.{rest_hash}\""))
}

pub(super) fn board<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    id: &str,
    cursor: Option<i64>,
) -> Snapshot {
    let mut body = card_array_body(cards, false);
    let rest_hash = if let Some(cursor) = cursor {
        let rest = format!("{{\"cursor\":\"{cursor}\"}}");
        body.push(',');
        body.push_str(&rest[1..]);
        digest(rest.as_bytes())
    } else {
        body.push('}');
        digest(b"{}")
    };
    Snapshot::new(body, format!("W/\"{id}.{rest_hash}\""))
}

pub(super) fn delta<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    removed: &[String],
    check: &str,
    cursor: i64,
) -> Bytes {
    let mut body = card_array_body(cards, false);
    body.push_str(",\"removedIds\":[");
    for (index, id) in removed.iter().enumerate() {
        if index > 0 {
            body.push(',');
        }
        write_js_string(id, &mut body);
    }
    // The checksum and cursor are decimal digits separated only by the checksum's dot.
    body.push_str(&format!(
        "],\"check\":\"{check}\",\"cursor\":\"{cursor}\"}}"
    ));
    Bytes::from(body)
}

fn card_array_body<'a>(cards: impl IntoIterator<Item = &'a Value>, versioned: bool) -> String {
    let mut body = String::from("{\"workItems\":[");
    for (index, card) in cards.into_iter().enumerate() {
        if index > 0 {
            body.push(',');
        }
        let start = body.len();
        write_js_value(card, &mut body);
        if versioned {
            // The digest omits the field it names, and `version` is last in the wire object.
            let version = digest(&body.as_bytes()[start..]);
            body.pop();
            body.push_str(",\"version\":");
            write_js_string(&version, &mut body);
            body.push('}');
        }
    }
    body.push(']');
    body
}

pub(super) fn hashed(body: String, headers: &HeaderMap) -> io::Result<Response> {
    hashed_snapshot(body).respond(headers)
}

pub(super) fn hashed_snapshot(body: String) -> Snapshot {
    let hash = digest(body.as_bytes());
    Snapshot::new(body, format!("W/\"{hash}\""))
}

/// The phase route names its body by the base object; `cards=true` adds a versioned-body variant.
pub(super) fn named_snapshot(body: String, names: &str) -> Snapshot {
    Snapshot::new(body, format!("W/\"{}.bodies\"", digest(names.as_bytes())))
}

pub(super) fn hashed_plain(body: String, headers: &HeaderMap) -> io::Result<Response> {
    let hash = digest(body.as_bytes());
    Snapshot::new(body, format!("W/\"{hash}\"")).respond_with(headers, false)
}

pub(super) fn send_delta(body: &Bytes, request: &HeaderMap) -> io::Result<Response> {
    let mut response = json_response(body, None, wants_gzip(request))?;
    set_response_headers(response.headers_mut(), request, "no-store", true);
    Ok(response)
}

fn json_response(
    body: &Bytes,
    cache: Option<&OnceLock<Bytes>>,
    gzip: bool,
) -> io::Result<Response> {
    let mut response = if gzip {
        let encoded = if let Some(encoded) = cache.and_then(OnceLock::get) {
            encoded.clone()
        } else {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(body)?;
            let encoded = Bytes::from(encoder.finish()?);
            if let Some(cache) = cache {
                let _ = cache.set(encoded.clone());
            }
            encoded
        };
        let mut response = encoded.into_response();
        response
            .headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        response
    } else {
        body.clone().into_response()
    };
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=UTF-8"),
    );
    Ok(response)
}

fn wants_gzip(request: &HeaderMap) -> bool {
    request
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .any(|value| accepts_gzip(value.as_bytes()))
}

fn set_response_headers(
    headers: &mut HeaderMap,
    request: &HeaderMap,
    cache: &'static str,
    gzip: bool,
) {
    add_cors(request, headers);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    if gzip {
        headers.insert(
            header::VARY,
            HeaderValue::from_static("Accept-Encoding, Origin"),
        );
    }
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
pub(super) fn write_js_value(value: &Value, out: &mut String) {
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
