use std::borrow::Cow;

use aes_gcm::{Nonce, Tag, aead::AeadInPlace};
use base64::Engine;
use serde_json::Value;

use super::{KEY_BASE64, SecretKey, URL_SAFE_NO_PAD, envelope_payload};

const MAX_NESTED_ENVELOPES: usize = 4;

pub(in crate::units) struct ReadSecret {
    pub(in crate::units) value: Value,
    pub(in crate::units) needs_reencryption: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReadError {
    InvalidEnvelope,
    WrongKey,
    UnknownKeyId(String),
}

impl ReadError {
    pub(in crate::units) fn message(&self) -> Cow<'_, str> {
        match self {
            Self::InvalidEnvelope => {
                Cow::Borrowed("[FactorySecretEncryption] Invalid encrypted value.")
            }
            Self::WrongKey => {
                Cow::Borrowed("[FactorySecretEncryption] Unable to decrypt encrypted value.")
            }
            Self::UnknownKeyId(id) => Cow::Owned(format!(
                "[FactorySecretEncryption] Unknown key id \"{id}\"."
            )),
        }
    }
}

pub(in crate::units) fn read_secret(
    key: &SecretKey,
    stored: Value,
) -> Result<ReadSecret, ReadError> {
    read_at_depth(key, stored, 0)
}

fn read_at_depth(key: &SecretKey, stored: Value, depth: usize) -> Result<ReadSecret, ReadError> {
    let Value::String(text) = stored else {
        return Ok(ReadSecret {
            value: stored,
            needs_reencryption: true,
        });
    };
    if let Some(encoded) = envelope_payload(&text) {
        let envelope = parse_envelope(encoded)?;
        let value = decrypt_envelope(key, &envelope)?;
        let nested = unwrap_nested(key, &value, depth);
        return Ok(ReadSecret {
            needs_reencryption: nested.is_some(),
            value: nested.unwrap_or(value),
        });
    }
    let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
        return Ok(ReadSecret {
            value: Value::String(text),
            needs_reencryption: true,
        });
    };
    if is_envelope_value(&parsed) {
        return Err(ReadError::InvalidEnvelope);
    }
    let nested = unwrap_nested(key, &parsed, depth).filter(|value| !value.is_null());
    Ok(ReadSecret {
        value: nested.unwrap_or(parsed),
        needs_reencryption: true,
    })
}

fn unwrap_nested(key: &SecretKey, value: &Value, depth: usize) -> Option<Value> {
    let encoded = envelope_payload(value.as_str()?)?;
    if depth >= MAX_NESTED_ENVELOPES {
        return None;
    }
    let envelope = parse_envelope(encoded).ok()?;
    let value = decrypt_envelope(key, &envelope).ok()?;
    Some(unwrap_nested(key, &value, depth + 1).unwrap_or(value))
}

fn decode_node_base64(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text).ok().or_else(|| {
        let mut normalized: Vec<_> = text
            .bytes()
            .take_while(|byte| *byte != b'=')
            .filter_map(|byte| match byte {
                b'-' => Some(b'+'),
                b'_' => Some(b'/'),
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => Some(byte),
                _ => None,
            })
            .collect();
        if normalized.len() % 4 == 1 {
            normalized.pop();
        }
        KEY_BASE64.decode(normalized).ok()
    })
}

fn parse_envelope(encoded: &str) -> Result<Value, ReadError> {
    let json = decode_node_base64(encoded).ok_or(ReadError::InvalidEnvelope)?;
    let envelope: Value = serde_json::from_str(&String::from_utf8_lossy(&json))
        .map_err(|_| ReadError::InvalidEnvelope)?;
    if ["keyId", "iv", "ciphertext", "tag"]
        .iter()
        .all(|field| envelope[field].is_string())
    {
        Ok(envelope)
    } else {
        Err(ReadError::InvalidEnvelope)
    }
}

fn is_envelope_value(value: &Value) -> bool {
    ["keyId", "iv", "ciphertext", "tag"]
        .iter()
        .all(|field| value[*field].is_string())
}

fn envelope_aad(envelope: &Value, id: &str) -> Vec<u8> {
    let scope = ["tenantId", "orgId", "userId", "providerId", "type"]
        .iter()
        .filter_map(|field| value_string(envelope, field).map(|value| format!("{field}={value}")))
        .collect::<Vec<_>>()
        .join("&");
    format!("v2|{id}|{scope}").into_bytes()
}

fn value_string<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value[field].as_str()
}

fn decrypt_envelope(key: &SecretKey, envelope: &Value) -> Result<Value, ReadError> {
    let id = envelope["keyId"]
        .as_str()
        .ok_or(ReadError::InvalidEnvelope)?;
    if id != "v1" && !id.starts_with("v2") {
        return Err(ReadError::UnknownKeyId(id.to_owned()));
    }
    let decode = |field: &str| {
        envelope[field]
            .as_str()
            .and_then(decode_node_base64)
            .ok_or(ReadError::WrongKey)
    };
    let iv: [u8; 12] = decode("iv")?.try_into().map_err(|_| ReadError::WrongKey)?;
    let tag: [u8; 16] = decode("tag")?.try_into().map_err(|_| ReadError::WrongKey)?;
    let mut ciphertext = decode("ciphertext")?;
    let aad = if id == "v1" {
        Vec::new()
    } else {
        envelope_aad(envelope, id)
    };
    key.0
        .decrypt_in_place_detached(&Nonce::from(iv), &aad, &mut ciphertext, &Tag::from(tag))
        .map_err(|_| ReadError::WrongKey)?;
    serde_json::from_str(&String::from_utf8_lossy(&ciphertext)).map_err(|_| ReadError::WrongKey)
}
