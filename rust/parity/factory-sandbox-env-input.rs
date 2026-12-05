//! Validation and authenticated encryption for the installed Factory sandbox-env contract.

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
use serde::Serialize;
use serde_json::Value;

#[cfg(test)]
#[path = "factory-secret-read.rs"]
pub(super) mod factory_secret_read;

const MAX_NAME: usize = 128;
const KEY_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireNone)
        .with_decode_allow_trailing_bits(true),
);
const ENVELOPE_PREFIX: &str = "mastra:factory-secret:v1:";
const MAX_VALUE: usize = 32_768;
const RESERVED: [&str; 2] = ["GH_TOKEN", "MASTRA_REPOSITORY_ACCESS_TOKEN"];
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
    if name == "MASTRA_BUILD_ENV_REVISION"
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

// Hono uses /^application\/json\b/i, including suffixes like application/json+vendor.
pub(super) fn json_content_type(bytes: &[u8]) -> bool {
    let prefix = b"application/json";
    bytes
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        && bytes
            .get(prefix.len())
            .is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_')
}

fn json_kind(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    }
}

/// Validate in Zod's key order. Only a PUT has a secret to replace.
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

/// Scarlett currently configures only the primary `v1` key. This edge writes the
/// existing Factory ciphertext envelope; it never decrypts a value for HTTP.
#[derive(Clone)]
pub(crate) struct SecretKey(Aes256Gcm);

#[derive(Debug, thiserror::Error)]
#[error("could not encrypt sandbox environment value")]
pub(super) struct EncryptError;

impl SecretKey {
    pub(crate) fn from_config(raw: &str) -> Option<Self> {
        // `Buffer.from(raw, "base64")` accepts either alphabet, padding and spaces.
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

    pub(super) fn encrypt<T: Serialize + ?Sized>(&self, value: &T) -> Result<String, EncryptError> {
        let mut nonce = Nonce::default();
        OsRng.try_fill_bytes(&mut nonce).map_err(|_| EncryptError)?;
        let plaintext = serde_json::to_vec(value).map_err(|_| EncryptError)?;
        let bytes = self
            .0
            .encrypt(&nonce, plaintext.as_slice())
            .map_err(|_| EncryptError)?;
        let (ciphertext, tag) = bytes.split_at(bytes.len() - 16);
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Envelope {
            key_id: &'static str,
            iv: String,
            ciphertext: String,
            tag: String,
        }
        let json = serde_json::to_vec(&Envelope {
            key_id: "v1",
            iv: URL_SAFE_NO_PAD.encode(nonce),
            ciphertext: URL_SAFE_NO_PAD.encode(ciphertext),
            tag: URL_SAFE_NO_PAD.encode(tag),
        })
        .map_err(|_| EncryptError)?;
        Ok(format!("{ENVELOPE_PREFIX}{}", URL_SAFE_NO_PAD.encode(json)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn name_rules_do_not_reserve_similar_valid_keys() {
        assert_eq!(
            name_error("MASTRA_REPOSITORY_ACCESS_TOKEN"),
            Some("This name is reserved by Factory.")
        );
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
}
