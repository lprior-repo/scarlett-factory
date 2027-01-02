use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hkdf::Hkdf;
use jiff::Timestamp;
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{Map, Value};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use super::{VaultCredentialRequest, VaultValues};
use crate::launch_environment;

pub const SIGNING_VARIABLE: &str = "SCARLETT_VAULT_KEY";
pub const ENCRYPTION_VARIABLE: &str = "SCARLETT_VAULT_ENCRYPTION_KEY";

const TICKET_DOMAIN: &str = "vault-request.v1";
const AUTHORITY_PREFIX: &str = "agent-api-vault:grant:v1:";
const ENCRYPTION_INFO: &[u8] = b"agent-api-vault-secrets";
pub(crate) const KEY_ID: &str = "default";
const CIPHERTEXT_VERSION: &str = "v2";
const IV_BYTES: usize = 12;
const AES_KEY_BYTES: usize = 32;
const MIN_SECRET_UNITS: usize = 32;
const MAX_FIELDS: usize = 10;
const MAX_FIELD_UNITS: usize = 8192;
const MAX_FIELD_NAME_BYTES: usize = 63;

#[derive(Debug, thiserror::Error)]
pub enum VaultConfigError {
    #[error("{variable} must be at least 32 characters")]
    TooShort { variable: &'static str },
    #[error("{variable} could not derive a Vault encryption key")]
    Derivation { variable: &'static str },
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum VaultCryptoError {
    #[error("Invalid Vault grant authority")]
    InvalidAuthority,
    #[error("Vault secret encryption failed")]
    Encryption,
    #[error("Vault secret decryption failed")]
    Decryption,
}

pub struct VaultConfig {
    pub(crate) keys: VaultKeys,
}

#[derive(Clone)]
pub(crate) struct VaultKeys {
    signing: Vec<u8>,
    encryption: Aes256Gcm,
}

impl VaultConfig {
    pub fn new(signing_secret: &str, encryption_secret: &str) -> Result<Self, VaultConfigError> {
        let signing = checked_secret(SIGNING_VARIABLE, signing_secret)?;
        let encryption = checked_secret(ENCRYPTION_VARIABLE, encryption_secret)?;
        Ok(Self {
            keys: VaultKeys::new(signing, encryption)?,
        })
    }

    pub fn from_launch_environment() -> Option<Self> {
        let signing = launch_environment::var(SIGNING_VARIABLE)?;
        let encryption = launch_environment::var(ENCRYPTION_VARIABLE)?;
        Self::new(&signing, &encryption).ok()
    }
}

fn checked_secret(variable: &'static str, secret: &str) -> Result<Vec<u8>, VaultConfigError> {
    if secret.encode_utf16().count() < MIN_SECRET_UNITS {
        return Err(VaultConfigError::TooShort { variable });
    }
    Ok(secret.as_bytes().to_vec())
}

impl VaultKeys {
    fn new(signing: Vec<u8>, encryption: Vec<u8>) -> Result<Self, VaultConfigError> {
        let hkdf = Hkdf::<Sha256>::new(None, &encryption);
        let mut key = [0_u8; AES_KEY_BYTES];
        hkdf.expand(ENCRYPTION_INFO, &mut key)
            .map_err(|_| VaultConfigError::Derivation {
                variable: ENCRYPTION_VARIABLE,
            })?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| VaultConfigError::Derivation {
            variable: ENCRYPTION_VARIABLE,
        })?;
        Ok(Self {
            signing,
            encryption: cipher,
        })
    }

    pub(crate) fn open_ticket(&self, ticket: &str) -> Option<VaultCredentialRequest> {
        let mut parts = ticket.split('.');
        let key_id = parts.next()?;
        let payload = parts.next()?;
        let mac = parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let key_id = String::from_utf8(URL_SAFE_NO_PAD.decode(key_id).ok()?).ok()?;
        if key_id != KEY_ID {
            return None;
        }
        if !self.verify_ticket_mac(format!("{TICKET_DOMAIN}.{payload}").as_bytes(), mac) {
            return None;
        }
        let claims: TicketClaims =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
        Some(claims.into_request())
    }

    fn verify_ticket_mac(&self, data: &[u8], mac: &str) -> bool {
        let Ok(expected) = URL_SAFE_NO_PAD.decode(mac) else {
            return false;
        };
        self.verify_with(&expected, data)
    }

    pub(crate) fn verify_grant_mac(&self, data: &[u8], mac: &str) -> bool {
        let Ok(expected) = STANDARD.decode(mac) else {
            return false;
        };
        self.verify_with(&expected, data)
    }

    fn verify_with(&self, expected: &[u8], data: &[u8]) -> bool {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.signing);
        let actual = hmac::sign(&key, data);
        actual.as_ref().ct_eq(expected).into()
    }

    pub(crate) fn sign(&self, data: &[u8]) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.signing);
        STANDARD.encode(hmac::sign(&key, data).as_ref())
    }

    pub(crate) fn sign_authority(&self, record: &Value) -> Result<String, VaultCryptoError> {
        let canonical = canonical_authority(record)?;
        Ok(self.sign(format!("{AUTHORITY_PREFIX}{canonical}").as_bytes()))
    }

    pub(crate) fn verify_authority(&self, record: &Value, key_id: &str, mac: &str) -> bool {
        if key_id != KEY_ID {
            return false;
        }
        let Ok(canonical) = canonical_authority(record) else {
            return false;
        };
        self.verify_grant_mac(format!("{AUTHORITY_PREFIX}{canonical}").as_bytes(), mac)
    }

    pub(crate) fn seal(&self, secret: &str, grant_id: &str) -> Result<String, VaultCryptoError> {
        let mut iv = [0_u8; IV_BYTES];
        SystemRandom::new()
            .fill(&mut iv)
            .map_err(|_| VaultCryptoError::Encryption)?;
        let encrypted = self
            .encryption
            .encrypt(
                &Nonce::from(iv),
                Payload {
                    msg: secret.as_bytes(),
                    aad: grant_id.as_bytes(),
                },
            )
            .map_err(|_| VaultCryptoError::Encryption)?;
        Ok(format!(
            "{CIPHERTEXT_VERSION}.{KEY_ID}.{}.{}",
            URL_SAFE_NO_PAD.encode(iv),
            URL_SAFE_NO_PAD.encode(encrypted)
        ))
    }

    #[cfg(test)]
    pub(crate) fn unseal(&self, sealed: &str, grant_id: &str) -> Result<String, VaultCryptoError> {
        let parts = sealed.split('.').collect::<Vec<_>>();
        if parts.len() != 4 || parts[0] != CIPHERTEXT_VERSION || parts[1] != KEY_ID {
            return Err(VaultCryptoError::Decryption);
        }
        let iv = URL_SAFE_NO_PAD
            .decode(parts[2])
            .map_err(|_| VaultCryptoError::Decryption)?;
        let iv: [u8; IV_BYTES] = iv.try_into().map_err(|_| VaultCryptoError::Decryption)?;
        let ciphertext = URL_SAFE_NO_PAD
            .decode(parts[3])
            .map_err(|_| VaultCryptoError::Decryption)?;
        let decrypted = self
            .encryption
            .decrypt(
                &Nonce::from(iv),
                Payload {
                    msg: ciphertext.as_slice(),
                    aad: grant_id.as_bytes(),
                },
            )
            .map_err(|_| VaultCryptoError::Decryption)?;
        String::from_utf8(decrypted).map_err(|_| VaultCryptoError::Decryption)
    }

    #[cfg(test)]
    pub(crate) fn sign_ticket(&self, claims: &Value) -> Result<String, VaultCryptoError> {
        let payload = serde_json::to_vec(claims).map_err(|_| VaultCryptoError::Encryption)?;
        let payload = URL_SAFE_NO_PAD.encode(payload);
        let mac = URL_SAFE_NO_PAD.encode(
            hmac::sign(
                &hmac::Key::new(hmac::HMAC_SHA256, &self.signing),
                format!("{TICKET_DOMAIN}.{payload}").as_bytes(),
            )
            .as_ref(),
        );
        Ok(format!(
            "{}.{}.{}",
            URL_SAFE_NO_PAD.encode(KEY_ID.as_bytes()),
            payload,
            mac
        ))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TicketClaims {
    id: String,
    org_id: String,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    environment_id: Option<String>,
    user_id: String,
    #[serde(default)]
    agent_id: Option<String>,
    label: String,
    hosts: Vec<String>,
    fields: Vec<TicketField>,
    #[serde(default)]
    expires_at: Option<String>,
    #[serde(default)]
    header: Option<String>,
    #[serde(default)]
    format: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TicketField {
    Named { name: String },
    Name(String),
}

impl TicketField {
    fn name(self) -> String {
        match self {
            Self::Named { name } => name,
            Self::Name(name) => name,
        }
    }
}

impl TicketClaims {
    fn into_request(self) -> VaultCredentialRequest {
        VaultCredentialRequest {
            id: self.id,
            org_id: self.org_id,
            project_id: self.project_id,
            environment_id: self.environment_id,
            user_id: self.user_id,
            agent_id: self.agent_id,
            label: self.label,
            hosts: self.hosts,
            fields: self.fields.into_iter().map(TicketField::name).collect(),
            expires_at: self
                .expires_at
                .as_deref()
                .and_then(|value| value.parse::<Timestamp>().ok()),
            header: self.header,
            format: self.format,
        }
    }
}

pub(crate) struct GrantAuthority {
    pub id: String,
    pub org_id: String,
    pub project_id: Option<String>,
    pub environment_id: Option<String>,
    pub owner_kind: String,
    pub owner_id: String,
    pub label: String,
    pub hosts: Vec<String>,
    pub delegate_agent_id: Option<String>,
    pub credential: Value,
    pub secret_ciphertext: Option<String>,
    pub created_at: String,
    pub revoked_at: Option<String>,
}

impl GrantAuthority {
    pub(crate) fn to_json(&self) -> Value {
        let mut record = Map::new();
        insert_optional(&mut record, "delegateAgentId", &self.delegate_agent_id);
        insert_optional(&mut record, "environmentId", &self.environment_id);
        insert_optional(&mut record, "projectId", &self.project_id);
        insert_optional(&mut record, "revokedAt", &self.revoked_at);
        insert_optional(&mut record, "secretCiphertext", &self.secret_ciphertext);
        record.insert(
            "createdAt".to_owned(),
            Value::String(self.created_at.clone()),
        );
        record.insert("credential".to_owned(), self.credential.clone());
        record.insert(
            "hosts".to_owned(),
            Value::Array(
                self.hosts
                    .iter()
                    .map(|host| Value::String(host.clone()))
                    .collect(),
            ),
        );
        record.insert("id".to_owned(), Value::String(self.id.clone()));
        record.insert("label".to_owned(), Value::String(self.label.clone()));
        record.insert("orgId".to_owned(), Value::String(self.org_id.clone()));
        record.insert("ownerId".to_owned(), Value::String(self.owner_id.clone()));
        record.insert(
            "ownerKind".to_owned(),
            Value::String(self.owner_kind.clone()),
        );
        Value::Object(record)
    }
}

fn insert_optional(record: &mut Map<String, Value>, key: &str, value: &Option<String>) {
    if let Some(value) = value {
        record.insert(key.to_owned(), Value::String(value.clone()));
    }
}

fn canonical_authority(record: &Value) -> Result<String, VaultCryptoError> {
    let Value::Object(map) = record else {
        return Err(VaultCryptoError::InvalidAuthority);
    };
    let mut keys = map
        .keys()
        .filter(|key| key.as_str() != "keyId" && key.as_str() != "mac")
        .collect::<Vec<_>>();
    keys.sort();
    let mut root = Map::new();
    for key in keys {
        if let Some(value) = map.get(key) {
            root.insert(key.clone(), canonical_json(value));
        }
    }
    serde_json::to_string(&Value::Object(root)).map_err(|_| VaultCryptoError::InvalidAuthority)
}

fn canonical_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys = map.keys().collect::<Vec<_>>();
            keys.sort();
            let mut sorted = Map::new();
            for key in keys {
                if let Some(value) = map.get(key) {
                    sorted.insert(key.clone(), canonical_json(value));
                }
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

pub(crate) fn host_matches(pattern: &str, host: &str) -> bool {
    let pattern = pattern.to_lowercase();
    let host = host.to_lowercase();
    match pattern.strip_prefix('*') {
        Some(suffix) => host.ends_with(suffix) && host.len() > suffix.len(),
        None => host == pattern,
    }
}

pub(crate) fn host_covers(outer: &str, inner: &str) -> bool {
    let outer = outer.to_lowercase();
    let inner = inner.to_lowercase();
    if !inner.starts_with("*.") {
        return host_matches(&outer, &inner);
    }
    outer == inner || (outer.starts_with("*.") && host_matches(&outer, &inner[2..]))
}

pub(crate) fn hosts_covered(outer: &[String], inner: &[String]) -> bool {
    inner
        .iter()
        .all(|old| outer.iter().any(|new| host_covers(new, old)))
}

pub(crate) struct FieldSecret {
    pub fields: Vec<String>,
    pub header: Option<String>,
    pub format: Option<String>,
    pub values: Value,
}

impl FieldSecret {
    pub(crate) fn credential_json(&self) -> Value {
        let mut credential = Map::new();
        credential.insert(
            "fields".to_owned(),
            Value::Array(
                self.fields
                    .iter()
                    .map(|field| Value::String(field.clone()))
                    .collect(),
            ),
        );
        if let (Some(header), Some(format)) = (&self.header, &self.format) {
            credential.insert("format".to_owned(), Value::String(format.clone()));
            credential.insert("header".to_owned(), Value::String(header.clone()));
        }
        credential.insert("type".to_owned(), Value::String("fields".to_owned()));
        Value::Object(credential)
    }
}

pub(crate) fn parse_field_values(
    values: &VaultValues,
    header: Option<&str>,
    format: Option<&str>,
) -> Result<FieldSecret, String> {
    if values.is_empty() || values.len() > MAX_FIELDS {
        return Err(format!("Field Vault grants need 1 to {MAX_FIELDS} fields"));
    }
    for (name, value) in values.entries() {
        if !is_field_name(name) {
            return Err(format!("Invalid Vault field name: {name}"));
        }
        if value.is_empty() || value.encode_utf16().count() > MAX_FIELD_UNITS {
            return Err(format!(
                "Vault field {name} must be a non-empty string up to {MAX_FIELD_UNITS} characters"
            ));
        }
    }
    if header.is_some() != format.is_some() {
        return Err("Field Vault grants need both header and format, or neither".to_owned());
    }
    if let (Some(header), Some(format)) = (header, format) {
        validate_header(header, format, values)?;
    }
    Ok(FieldSecret {
        fields: values
            .entries()
            .iter()
            .map(|(name, _)| name.clone())
            .collect(),
        header: header.map(str::to_owned),
        format: format.map(str::to_owned),
        values: values_json(values),
    })
}

fn values_json(values: &VaultValues) -> Value {
    let mut object = Map::new();
    for (name, value) in values.entries() {
        object.insert(name.clone(), Value::String(value.clone()));
    }
    Value::Object(object)
}

fn is_field_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    let rest = chars.as_str();
    rest.len() <= MAX_FIELD_NAME_BYTES
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn validate_header(header: &str, format: &str, values: &VaultValues) -> Result<(), String> {
    if header.is_empty() {
        return Err("Field Vault grant header and format must be strings".to_owned());
    }
    let used = placeholders(format);
    if used.is_empty() {
        return Err("Field Vault grant format must use at least one {{field}}".to_owned());
    }
    let unknown = used
        .iter()
        .filter(|name| !values.contains_key(name))
        .cloned()
        .collect::<Vec<_>>();
    if !unknown.is_empty() {
        return Err(format!(
            "Field Vault grant format uses unknown fields: {}",
            unknown.join(", ")
        ));
    }
    if !valid_header(header, &fill_format(format, values)) {
        return Err("Field Vault grant header is not a valid HTTP header".to_owned());
    }
    Ok(())
}

fn placeholders(format: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = format;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            break;
        };
        let name = &after[..end];
        if is_field_name(name) {
            found.push(name.to_owned());
        }
        rest = &after[end + 2..];
    }
    found
}

fn fill_format(format: &str, values: &VaultValues) -> String {
    let mut filled = String::with_capacity(format.len());
    let mut rest = format;
    while let Some(start) = rest.find("{{") {
        filled.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            filled.push_str(&rest[start..]);
            return filled;
        };
        let name = &after[..end];
        let whole = &rest[..start + 2 + end + 2];
        match values.get(name).filter(|_| is_field_name(name)) {
            Some(value) => filled.push_str(value),
            None => filled.push_str(whole),
        }
        rest = &after[end + 2..];
    }
    filled.push_str(rest);
    filled
}

fn valid_header(name: &str, value: &str) -> bool {
    if name.is_empty() || !name.bytes().all(valid_header_name_byte) {
        return false;
    }
    !value
        .bytes()
        .any(|byte| !matches!(byte, b'\t' | 0x20..=0x7e | 0x80..=0xff))
}

fn valid_header_name_byte(byte: u8) -> bool {
    matches!(
        byte,
        b'!' | b'#'
            | b'$'
            | b'%'
            | b'&'
            | b'\''
            | b'*'
            | b'+'
            | b'-'
            | b'.'
            | b'^'
            | b'_'
            | b'`'
            | b'|'
            | b'~'
            | b'0'..=b'9'
            | b'a'..=b'z'
            | b'A'..=b'Z'
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn secret() -> String {
        ["hunt", "er2"].concat()
    }

    fn config() -> VaultConfig {
        VaultConfig::new(
            "signing-secret-that-is-long-enough-1234",
            "encryption-secret-that-is-long-enough-5678",
        )
        .expect("vault config")
    }

    fn claims() -> Value {
        json!({
            "id": "req-1",
            "orgId": "o",
            "projectId": "p",
            "environmentId": "e",
            "userId": "u",
            "agentId": "a",
            "label": "Acme",
            "hosts": ["api.acme.test"],
            "fields": [{"name": "username"}, "password"],
            "expiresAt": "2099-01-01T00:00:00Z",
            "header": null,
            "format": null
        })
    }

    #[test]
    fn signed_ticket_opens_only_with_original_signature() {
        let config = config();
        let ticket = config.keys.sign_ticket(&claims()).expect("signed ticket");
        let opened = config.keys.open_ticket(&ticket).expect("opened request");
        assert_eq!(opened.id, "req-1");
        assert_eq!(opened.org_id, "o");
        assert_eq!(opened.project_id.as_deref(), Some("p"));
        assert_eq!(opened.environment_id.as_deref(), Some("e"));
        assert_eq!(opened.user_id, "u");
        assert_eq!(opened.agent_id.as_deref(), Some("a"));
        assert_eq!(opened.fields, ["username", "password"]);
        assert_eq!(opened.hosts, ["api.acme.test"]);
        assert!(opened.expires_at.is_some());

        let mut parts = ticket.split('.').map(str::to_owned).collect::<Vec<_>>();
        let replacement = if parts[2].starts_with('A') { "B" } else { "A" };
        parts[2].replace_range(..1, replacement);
        assert!(config.keys.open_ticket(&parts.join(".")).is_none());
        assert!(config.keys.open_ticket("not-a-ticket").is_none());
    }

    #[test]
    fn secrets_are_sealed_per_grant() {
        let config = config();
        let sealed = config
            .keys
            .seal(&secret(), "grant-1")
            .expect("sealed secret");
        assert!(sealed.starts_with("v2.default."));
        assert_eq!(
            config.keys.unseal(&sealed, "grant-1").expect("unsealed"),
            secret()
        );
        assert!(config.keys.unseal(&sealed, "grant-2").is_err());
    }

    #[test]
    fn host_patterns_only_cover_requested_hosts() {
        assert!(host_matches("api.acme.test", "API.ACME.TEST"));
        assert!(host_matches("*.acme.test", "api.acme.test"));
        assert!(!host_matches("*.acme.test", "acme.test"));
        assert!(!host_matches("acme.test", "api.acme.test"));
        assert!(host_covers("*.acme.test", "*.acme.test"));
        assert!(!hosts_covered(
            &["api.acme.test".to_owned()],
            &["*.acme.test".to_owned()]
        ));
    }

    #[test]
    fn field_values_are_validated_before_sealing() {
        let values = VaultValues::new(vec![
            ("username".to_owned(), "octo".to_owned()),
            ("password".to_owned(), secret()),
        ]);
        let parsed = parse_field_values(&values, None, None).expect("secret");
        assert_eq!(parsed.fields, ["username", "password"]);
        assert!(parsed.header.is_none());
        assert_eq!(parsed.values["username"], "octo");

        let invalid = VaultValues::new(vec![("9bad".to_owned(), "x".to_owned())]);
        assert!(parse_field_values(&invalid, None, None).is_err());
        assert!(parse_field_values(&VaultValues::default(), None, None).is_err());

        let templated = VaultValues::new(vec![("token".to_owned(), secret())]);
        assert!(parse_field_values(&templated, Some("X-Token"), Some("{{token}}")).is_ok());
        assert!(parse_field_values(&templated, Some("X-Token"), Some("{{other}}")).is_err());
        assert!(parse_field_values(&templated, Some("X-Token"), None).is_err());
    }
}
