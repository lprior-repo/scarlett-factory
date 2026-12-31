use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, OsRng, rand_core::RngCore},
};
use base64::{
    Engine, alphabet,
    engine::{
        DecodePaddingMode,
        general_purpose::{GeneralPurpose, GeneralPurposeConfig, URL_SAFE_NO_PAD},
    },
};
use serde_json::Value;

#[path = "factory-secret-read.rs"]
pub(super) mod factory_secret_read;

const MAX_NAME: usize = 128;
const KEY_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireNone)
        .with_decode_allow_trailing_bits(true),
);
const CURRENT_KEY_ID: &str = "v2";
const CURRENT_AAD: &[u8] = b"v2|v2|";
const ENVELOPE_PREFIX: &str = "scarlett:factory-secret:v1:";

// Existing databases can still contain envelopes written before the rename.
// Recognize both on read; new ciphertext always uses the Scarlett prefix.
fn envelope_payload(stored: &str) -> Option<&str> {
    stored
        .strip_prefix(ENVELOPE_PREFIX)
        .or_else(|| stored.strip_prefix("mastra:factory-secret:v1:"))
}
const MAX_VALUE: usize = 32_768;
const RESERVED: [&str; 3] = [
    "GH_TOKEN",
    "SCARLETT_REPOSITORY_ACCESS_TOKEN",
    "SCARLETT_REPOSITORY_ACCESS_TOKEN",
];
const EXACT_RESERVED: [&str; 2] = ["SCARLETT_BUILD_ENV_REVISION", "SCARLETT_BUILD_ENV_REVISION"];
const OBJECT_PROTOTYPE: [&str; 12] = [
    "constructor",
    "__defineGetter__",
    "__defineSetter__",
    "hasOwnProperty",
    "__lookupGetter__",
    "__lookupSetter__",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "valueOf",
    "__proto__",
    "toLocaleString",
];
const APPLIES_ERROR: &str = r#"Invalid option: expected one of "build"|"runtime"|"both""#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AppliesTo {
    Build,
    Runtime,
    Both,
}

impl AppliesTo {
    pub(super) fn wire(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Runtime => "runtime",
            Self::Both => "both",
        }
    }

    pub(super) fn builds(self) -> bool {
        matches!(self, Self::Build | Self::Both)
    }
}

pub(super) fn name_error(name: &str) -> Option<&'static str> {
    if name.chars().take(MAX_NAME + 1).count() > MAX_NAME {
        return Some("Use at most 128 characters.");
    }
    let mut bytes = name.bytes();
    if !bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Some("Use letters, digits and underscores, not starting with a digit.");
    }
    if EXACT_RESERVED.contains(&name)
        || RESERVED.iter().any(|reserved| {
            name == *reserved
                || name
                    .strip_prefix(reserved)
                    .and_then(|tail| tail.strip_prefix('_'))
                    .is_some_and(|suffix| {
                        !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
                    })
        })
    {
        return Some("This name is reserved by Factory.");
    }
    OBJECT_PROTOTYPE
        .contains(&name)
        .then_some("This name can't be used.")
}

pub(super) fn json_content_type(bytes: &[u8]) -> bool {
    let prefix = b"application/json";
    bytes
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        && bytes
            .get(prefix.len())
            .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_')
}

use scarlett_core::domain::js_text::json_type as json_kind;

pub(super) fn parse(value: &Value, set: bool) -> Result<(Option<&str>, AppliesTo), String> {
    let Some(object) = value.as_object() else {
        return Err(format!(
            "Invalid input: expected object, received {}",
            json_kind(Some(value))
        ));
    };
    let secret = if set {
        let value = object.get("value");
        let Some(text) = value.and_then(Value::as_str) else {
            return Err(format!(
                "Invalid input: expected string, received {}",
                json_kind(value)
            ));
        };
        if text.chars().take(MAX_VALUE + 1).count() > MAX_VALUE {
            return Err("Too big: expected string to have <=32768 characters".to_owned());
        }
        if text.contains('\0') {
            return Err("Values can't contain NUL characters.".to_owned());
        }
        Some(text)
    } else {
        None
    };
    let applies = match object.get("appliesTo").and_then(Value::as_str) {
        Some("build") => AppliesTo::Build,
        Some("runtime") => AppliesTo::Runtime,
        Some("both") => AppliesTo::Both,
        _ => return Err(APPLIES_ERROR.to_owned()),
    };
    Ok((secret, applies))
}

#[derive(Clone)]
pub(crate) struct SecretKey(Aes256Gcm);

#[derive(Debug, thiserror::Error)]
#[error("could not encrypt sandbox environment value")]
pub(super) struct EncryptError;

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Envelope<T> {
    key_id: T,
    iv: T,
    ciphertext: T,
    tag: T,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum DecryptError {
    #[error("[FactorySecretEncryption] Invalid encrypted value.")]
    Envelope,
    #[error("[FactorySecretEncryption] Unknown key id.")]
    Key,
    #[error("[FactorySecretEncryption] Unable to decrypt encrypted value.")]
    Decode,
}

impl SecretKey {
    pub(crate) fn from_config(raw: &str) -> Option<Self> {
        let encoded: Vec<u8> = raw
            .bytes()
            .take_while(|b| *b != b'=')
            .filter_map(|b| match b {
                b'-' => Some(b'+'),
                b'_' => Some(b'/'),
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => Some(b),
                _ => None,
            })
            .collect();
        let decoded = KEY_BASE64.decode(encoded).ok()?;
        Aes256Gcm::new_from_slice(&decoded).ok().map(Self)
    }

    pub(super) fn encrypt<T: serde::Serialize + ?Sized>(
        &self,
        secret: &T,
    ) -> Result<String, EncryptError> {
        let mut nonce = Nonce::default();
        OsRng.try_fill_bytes(&mut nonce).map_err(|_| EncryptError)?;
        let plaintext = serde_json::to_vec(secret).map_err(|_| EncryptError)?;
        let aad = CURRENT_AAD;
        let bytes = self
            .0
            .encrypt(
                &nonce,
                aes_gcm::aead::Payload {
                    msg: plaintext.as_slice(),
                    aad,
                },
            )
            .map_err(|_| EncryptError)?;
        let (ciphertext, tag) = bytes.split_at(bytes.len() - 16);
        let iv = URL_SAFE_NO_PAD.encode(nonce);
        let ciphertext = URL_SAFE_NO_PAD.encode(ciphertext);
        let tag = URL_SAFE_NO_PAD.encode(tag);
        let json = serde_json::to_vec(&Envelope {
            key_id: CURRENT_KEY_ID,
            iv: iv.as_str(),
            ciphertext: ciphertext.as_str(),
            tag: tag.as_str(),
        })
        .map_err(|_| EncryptError)?;
        Ok(format!("{ENVELOPE_PREFIX}{}", URL_SAFE_NO_PAD.encode(json)))
    }

    pub(super) fn decrypt(&self, stored: &str) -> Result<Value, DecryptError> {
        self.decrypt_at_depth(stored, 0)
    }

    fn decrypt_at_depth(&self, stored: &str, depth: u8) -> Result<Value, DecryptError> {
        let value = match envelope_payload(stored) {
            Some(encoded) => self.decrypt_envelope(encoded)?,
            None => serde_json::from_str(stored).unwrap_or_else(|_| Value::from(stored)),
        };
        if depth < 4
            && let Some(nested) = value.as_str().filter(|s| envelope_payload(s).is_some())
            && let Ok(decoded) = self.decrypt_at_depth(nested, depth + 1)
        {
            return Ok(decoded);
        }
        Ok(value)
    }

    fn decrypt_envelope(&self, encoded: &str) -> Result<Value, DecryptError> {
        let envelope = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| DecryptError::Envelope)?;
        let envelope: Envelope<String> =
            serde_json::from_slice(&envelope).map_err(|_| DecryptError::Envelope)?;
        // The legacy format has no associated data. Never retry a failed v2
        // authentication with the legacy parameters.
        let aad: &[u8] = match envelope.key_id.as_str() {
            "v1" => &[],
            CURRENT_KEY_ID => CURRENT_AAD,
            _ => return Err(DecryptError::Key),
        };
        let decode = |text| {
            URL_SAFE_NO_PAD
                .decode(text)
                .map_err(|_| DecryptError::Decode)
        };
        let iv: [u8; 12] = decode(envelope.iv)?
            .try_into()
            .map_err(|_| DecryptError::Decode)?;
        let tag: [u8; 16] = decode(envelope.tag)?
            .try_into()
            .map_err(|_| DecryptError::Decode)?;
        let mut ciphertext = decode(envelope.ciphertext)?;
        ciphertext.extend_from_slice(&tag);
        let plaintext = self
            .0
            .decrypt(
                &Nonce::from(iv),
                aes_gcm::aead::Payload {
                    msg: &ciphertext,
                    aad,
                },
            )
            .map_err(|_| DecryptError::Decode)?;
        serde_json::from_slice(&plaintext).map_err(|_| DecryptError::Decode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn name_rules_do_not_reserve_similar_valid_keys() {
        assert_eq!(
            name_error("GH_TOKEN"),
            Some("This name is reserved by Factory.")
        );
        assert_eq!(
            name_error("SCARLETT_REPOSITORY_ACCESS_TOKEN"),
            Some("This name is reserved by Factory.")
        );
        assert_eq!(
            name_error("SCARLETT_REPOSITORY_ACCESS_TOKEN_42"),
            Some("This name is reserved by Factory.")
        );
        assert_eq!(
            name_error("SCARLETT_REPOSITORY_ACCESS_TOKEN"),
            Some("This name is reserved by Factory.")
        );
        assert_eq!(
            name_error("SCARLETT_REPOSITORY_ACCESS_TOKEN_42"),
            Some("This name is reserved by Factory.")
        );
        assert_eq!(
            name_error("SCARLETT_BUILD_ENV_REVISION"),
            Some("This name is reserved by Factory.")
        );
        assert_eq!(
            name_error("SCARLETT_BUILD_ENV_REVISION"),
            Some("This name is reserved by Factory.")
        );
        assert_eq!(name_error("SCARLETT_BUILD_ENV_REVISION_42"), None);
        assert_eq!(name_error("SCARLETT_BUILD_ENV_REVISION_42"), None);
        assert_eq!(name_error("SCARLETT_REPOSITORY_ACCESS_TOKEN_"), None);
        assert_eq!(
            name_error("GH_TOKEN_42"),
            Some("This name is reserved by Factory.")
        );
        assert_eq!(name_error("GH_TOKEN_"), None);
        assert_eq!(name_error("constructor"), Some("This name can't be used."));
        assert!(name_error("a\n").is_some());
        assert_eq!(name_error(&"Z".repeat(128)), None);
        assert_eq!(
            name_error(&"Z".repeat(129)),
            Some("Use at most 128 characters.")
        );
        assert_eq!(
            name_error(&format!("{}🦀", "Z".repeat(MAX_NAME - 1))),
            Some("Use letters, digits and underscores, not starting with a digit.")
        );
    }

    #[test]
    fn set_counts_code_points_and_reports_the_first_issue() {
        let allowed = json!({"value":"😀".repeat(MAX_VALUE),"appliesTo":"build"});
        assert_eq!(parse(&allowed, true).map(|(_, a)| a), Ok(AppliesTo::Build));
        let long = json!({"value":"😀".repeat(MAX_VALUE + 1),"appliesTo":"wrong"});
        assert_eq!(
            parse(&long, true),
            Err("Too big: expected string to have <=32768 characters".to_owned())
        );
        assert_eq!(
            parse(&json!({"value":"\0","appliesTo":"wrong"}), true),
            Err("Values can't contain NUL characters.".to_owned())
        );
        assert_eq!(
            parse(&json!({"value":"\0","appliesTo":"runtime"}), false),
            Ok((None, AppliesTo::Runtime))
        );
    }

    #[test]
    fn media_type_matches_the_factory_word_boundary() {
        assert!(json_content_type(b"Application/JSON; charset=utf-8"));
        assert!(json_content_type(b"application/json+vendor"));
        assert!(!json_content_type(b"application/jsonp"));
        assert!(!json_content_type(b"application/json_1"));
        assert!(!json_content_type(b" application/json"));
    }

    #[test]
    fn envelope_version_is_authenticated() {
        let key = SecretKey::from_config(&URL_SAFE_NO_PAD.encode([7u8; 32])).expect("test key");
        let stored = key.encrypt("fixture").expect("test ciphertext");
        let decoded = URL_SAFE_NO_PAD
            .decode(envelope_payload(&stored).expect("prefix"))
            .expect("base64");
        let mut envelope: Value = serde_json::from_slice(&decoded).expect("envelope");
        for id in ["v1", "unknown"] {
            envelope["keyId"] = json!(id);
            let encoded = URL_SAFE_NO_PAD.encode(envelope.to_string());
            assert!(key.decrypt_envelope(&encoded).is_err());
        }
    }

    #[test]
    fn prints_integration_readiness_seed() {
        let primary = SecretKey::from_config("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=")
            .expect("valid primary fixture key");
        let other = SecretKey::from_config("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=")
            .expect("valid alternate fixture key");
        let value = json!({"token": "synthetic-github-token"});
        let healthy = primary.encrypt(&value).expect("encrypt healthy fixture");
        let mismatch = other.encrypt(&value).expect("encrypt wrong-key fixture");
        let corrupt = "scarlett:factory-secret:v1:not-a-valid-envelope";
        assert_eq!(
            primary.decrypt(&healthy).expect("decrypt healthy fixture"),
            value
        );
        assert!(primary.decrypt(&mismatch).is_err());
        assert!(primary.decrypt(corrupt).is_err());
        println!(
            "INTEGRATION_READINESS_SEEDS={}",
            serde_json::to_string(&json!({
                "healthy": healthy,
                "mismatch": mismatch,
                "corrupt": corrupt,
            }))
            .expect("serialize seeds")
        );
    }
}
