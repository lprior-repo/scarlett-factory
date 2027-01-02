use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Map, Value};
use sha2_modern::Sha256;

use crate::github::js::js_trim;

pub const SUPPORTED_EVENTS: [&str; 6] = [
    "issues",
    "issue_comment",
    "pull_request",
    "pull_request_review",
    "pull_request_review_comment",
    "push",
];

#[derive(Debug, Clone, Copy, Default)]
pub struct DeliveryHeaders<'a> {
    pub event: Option<&'a str>,
    pub delivery_id: Option<&'a str>,
    pub signature: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedWebhook {
    pub event: String,
    pub delivery_id: String,
    pub payload: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rejection {
    pub status: u16,
    pub body: Value,
}

fn normalize_header(value: Option<&str>) -> Option<&str> {
    value.map(js_trim).filter(|trimmed| !trimmed.is_empty())
}

fn rejection(status: u16, error: &str, message: &str) -> Rejection {
    Rejection {
        status,
        body: serde_json::json!({ "error": error, "message": message }),
    }
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    hex.as_bytes()
        .chunks(2)
        .map(|pair| {
            let high = char::from(*pair.first()?).to_digit(16)?;
            let low = char::from(*pair.get(1)?).to_digit(16)?;
            match u8::try_from(high * 16 + low) {
                Ok(byte) => Some(byte),
                Err(_) => None,
            }
        })
        .collect()
}

fn verify_signature(raw_body: &[u8], signature: &str, secret: &str) -> bool {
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
    mac.update(raw_body);
    mac.verify_slice(&received).is_ok()
}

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

    if !verify_signature(raw_body, signature, secret) {
        return Err(rejection(
            401,
            "unauthorized",
            "Invalid GitHub webhook signature",
        ));
    }

    let json_body = match raw_body.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        Some(body) => body,
        None => raw_body,
    };
    let Ok(body_text) = std::str::from_utf8(json_body) else {
        return Err(rejection(400, "bad_request", "Malformed JSON payload"));
    };

    let payload = match serde_json::from_str::<Value>(body_text) {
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

pub fn is_supported_event(event: &str) -> bool {
    SUPPORTED_EVENTS.contains(&event)
}

pub fn acknowledged(ignored: bool) -> Value {
    if ignored {
        serde_json::json!({ "ok": true, "ignored": true })
    } else {
        serde_json::json!({ "ok": true })
    }
}
