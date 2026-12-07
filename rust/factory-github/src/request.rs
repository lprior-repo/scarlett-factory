//! Request ingress: header normalization, HMAC signature verification, and JSON body parsing.

use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Map, Value};
use sha2::Sha256;

use crate::js::js_trim;

/// Event types the webhook dispatches. Anything else is acknowledged as ignored.
pub const SUPPORTED_EVENTS: [&str; 6] = [
    "issues",
    "issue_comment",
    "pull_request",
    "pull_request_review",
    "pull_request_review_comment",
    "push",
];

/// Raw delivery headers, as read from the request.
#[derive(Debug, Clone, Copy, Default)]
pub struct DeliveryHeaders<'a> {
    pub event: Option<&'a str>,
    pub delivery_id: Option<&'a str>,
    pub signature: Option<&'a str>,
}

/// A delivery whose headers, signature, and JSON body were accepted.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedWebhook {
    pub event: String,
    pub delivery_id: String,
    pub payload: Map<String, Value>,
}

/// A terminal HTTP response produced before dispatch.
#[derive(Debug, Clone, PartialEq)]
pub struct Rejection {
    pub status: u16,
    pub body: Value,
}

/// Trimmed header value, or `None` when absent or blank.
fn normalize_header(value: Option<&str>) -> Option<&str> {
    value.map(js_trim).filter(|trimmed| !trimmed.is_empty())
}

fn rejection(status: u16, error: &str, message: &str) -> Rejection {
    Rejection {
        status,
        body: serde_json::json!({ "error": error, "message": message }),
    }
}

/// Decodes a lowercase or uppercase hex string into bytes; `None` on any non-hex digit.
fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    hex.as_bytes()
        .chunks(2)
        .map(|pair| {
            let high = char::from(pair[0]).to_digit(16)?;
            let low = char::from(pair[1]).to_digit(16)?;
            u8::try_from(high * 16 + low).ok()
        })
        .collect()
}

/// Mirrors the original `verifySignature`: a `sha256=` prefix, exactly 64 hex
/// digits, and a constant-time HMAC-SHA256 comparison over the decoded body text.
fn verify_signature(body_text: &str, signature: &str, secret: &str) -> bool {
    let Some(signature_hex) = signature.strip_prefix("sha256=") else {
        return false;
    };
    if signature_hex.len() != 64 || !signature_hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    let Some(received) = decode_hex(signature_hex) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body_text.as_bytes());
    mac.verify_slice(&received).is_ok()
}

/// Validates a delivery exactly as the original `parseGithubWebhook` does.
///
/// `secret` is the configured webhook secret; an empty secret is unconfigured.
/// `raw_body` is the request body bytes, decoded to text lossily like `Request.text()`.
pub fn parse(
    secret: Option<&str>,
    headers: DeliveryHeaders<'_>,
    raw_body: &[u8],
) -> Result<ParsedWebhook, Rejection> {
    let Some(secret) = secret.filter(|secret| !secret.is_empty()) else {
        return Err(rejection(
            401,
            "unauthorized",
            "GitHub webhook secret is not configured",
        ));
    };
    let event = normalize_header(headers.event)
        .ok_or_else(|| rejection(400, "bad_request", "Missing x-github-event header"))?;
    let delivery_id = normalize_header(headers.delivery_id)
        .ok_or_else(|| rejection(400, "bad_request", "Missing x-github-delivery header"))?;
    let signature = normalize_header(headers.signature)
        .ok_or_else(|| rejection(401, "unauthorized", "Missing x-hub-signature-256 header"))?;

    let body_text = String::from_utf8_lossy(raw_body);
    if !verify_signature(&body_text, signature, secret) {
        return Err(rejection(
            401,
            "unauthorized",
            "Invalid GitHub webhook signature",
        ));
    }

    let payload = match serde_json::from_str::<Value>(&body_text) {
        Ok(Value::Object(payload)) => payload,
        Ok(_) => {
            return Err(rejection(
                400,
                "bad_request",
                "Payload must be a JSON object",
            ));
        }
        Err(_) => return Err(rejection(400, "bad_request", "Malformed JSON payload")),
    };

    Ok(ParsedWebhook {
        event: event.to_owned(),
        delivery_id: delivery_id.to_owned(),
        payload,
    })
}

/// Whether the webhook dispatches this event type (other events are acknowledged as ignored).
pub fn is_supported_event(event: &str) -> bool {
    SUPPORTED_EVENTS.contains(&event)
}

/// Body for a successfully accepted delivery.
pub fn acknowledged(ignored: bool) -> Value {
    if ignored {
        serde_json::json!({ "ok": true, "ignored": true })
    } else {
        serde_json::json!({ "ok": true })
    }
}
