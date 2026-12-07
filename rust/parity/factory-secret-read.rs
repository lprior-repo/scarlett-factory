//! Read the v1 envelopes written by Scarlett's configured Factory encryptor.
//!
//! Kept in the parity target until credential storage initialization and tenant
//! listing are ported. The decrypted value never belongs in a catalog response.

use std::borrow::Cow;

use aes_gcm::{Nonce, Tag, aead::AeadInPlace};
use base64::Engine;
use serde_json::Value;

use super::{ENVELOPE_PREFIX, KEY_BASE64, SecretKey, URL_SAFE_NO_PAD};

const MAX_NESTED_ENVELOPES: usize = 4;

pub(in crate::units) struct ReadSecret {
    pub(in crate::units) value: Value,
    pub(in crate::units) needs_reencryption: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::units) enum ReadError {
    InvalidEnvelope,
    MissingKey,
    WrongKey,
    UnknownKeyId(String),
}

impl ReadError {
    pub(in crate::units) fn message(&self) -> Cow<'_, str> {
        match self {
            Self::InvalidEnvelope => {
                Cow::Borrowed("[FactorySecretEncryption] Invalid encrypted value.")
            }
            Self::MissingKey => Cow::Borrowed(
                "[FactorySecretEncryption] Value is encrypted, but this instance has no secret encryption key configured. Configure 'secretEncryption' with the same key on every Factory instance.",
            ),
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
    key: Option<&SecretKey>,
    stored: Value,
) -> Result<ReadSecret, ReadError> {
    read_at_depth(key, stored, 0)
}

fn read_at_depth(
    key: Option<&SecretKey>,
    stored: Value,
    depth: usize,
) -> Result<ReadSecret, ReadError> {
    let Value::String(text) = stored else {
        return Ok(ReadSecret {
            value: stored,
            needs_reencryption: key.is_some(),
        });
    };
    if let Some(encoded) = text.strip_prefix(ENVELOPE_PREFIX) {
        return match (parse_envelope(encoded), key) {
            (Err(_), None) => Ok(ReadSecret {
                value: Value::String(text),
                needs_reencryption: true,
            }),
            (Err(error), Some(_)) => Err(error),
            (Ok(_), None) => Err(ReadError::MissingKey),
            (Ok(envelope), Some(key)) => {
                let value = decrypt_envelope(key, &envelope)?;
                let nested = unwrap_nested(key, &value, depth);
                Ok(ReadSecret {
                    needs_reencryption: nested.is_some(),
                    value: nested.unwrap_or(value),
                })
            }
        };
    }
    let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
        return Ok(ReadSecret {
            value: Value::String(text),
            needs_reencryption: true,
        });
    };
    let nested = key
        .and_then(|key| unwrap_nested(key, &parsed, depth))
        .filter(|value| !value.is_null());
    Ok(ReadSecret {
        value: nested.unwrap_or(parsed),
        needs_reencryption: key.is_some(),
    })
}

fn unwrap_nested(key: &SecretKey, value: &Value, depth: usize) -> Option<Value> {
    let encoded = value.as_str()?.strip_prefix(ENVELOPE_PREFIX)?;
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

fn decrypt_envelope(key: &SecretKey, envelope: &Value) -> Result<Value, ReadError> {
    if let Some(id) = envelope["keyId"].as_str()
        && id != "v1"
    {
        return Err(ReadError::UnknownKeyId(id.to_owned()));
    }
    let decode = |field: &str| {
        envelope[field]
            .as_str()
            .and_then(decode_node_base64)
            .ok_or(ReadError::WrongKey)
    };
    // The shipped writer always emits a 96-bit nonce and a full 128-bit tag.
    let iv: [u8; 12] = decode("iv")?.try_into().map_err(|_| ReadError::WrongKey)?;
    let tag: [u8; 16] = decode("tag")?.try_into().map_err(|_| ReadError::WrongKey)?;
    let mut ciphertext = decode("ciphertext")?;
    key.0
        .decrypt_in_place_detached(&Nonce::from(iv), b"", &mut ciphertext, &Tag::from(tag))
        .map_err(|_| ReadError::WrongKey)?;
    serde_json::from_str(&String::from_utf8_lossy(&ciphertext)).map_err(|_| ReadError::WrongKey)
}

#[test]
#[ignore = "requires synthetic receipts checked in as factory-secret-read-original.json"]
fn matches_installed_factory_secret_reads() {
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Deserialize)]
    struct Case {
        name: String,
        key: Option<String>,
        input: Value,
        expected: Value,
    }

    let file = std::env::var_os("SCARLETT_SECRET_READ_RECEIPTS").expect("synthetic receipt path");
    let bytes = std::fs::read(file).expect("read synthetic receipts");
    let cases: Vec<Case> = serde_json::from_slice(&bytes).expect("valid synthetic receipts");
    assert!(!cases.is_empty());
    let count = cases.len();
    for case in cases {
        let key = case
            .key
            .as_deref()
            .map(|encoded| SecretKey::from_config(encoded).expect("synthetic 32 byte key"));
        let actual = match read_secret(key.as_ref(), case.input) {
            Ok(result) => {
                json!({"value": result.value, "needsReencryption": result.needs_reencryption})
            }
            Err(ReadError::InvalidEnvelope) => json!({"error": "invalid_envelope"}),
            Err(ReadError::MissingKey) => json!({"error": "missing_key"}),
            Err(ReadError::WrongKey | ReadError::UnknownKeyId(_)) => json!({"error": "wrong_key"}),
        };
        assert_eq!(actual, case.expected, "{}", case.name);
    }
    println!("Matched {count} installed Factory secret-read cases");
}
