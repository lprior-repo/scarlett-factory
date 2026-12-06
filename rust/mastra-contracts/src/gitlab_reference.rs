//! GitLab source, issue, and merge-request opaque reference codecs.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/integration.js`,
//! `encodeSourceId`/`encodeIssueReference`/`decode*Reference` (611–638),
//! `encodeOpaque`/`decodeOpaque` and the three validators (649–679).

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Map, Number, Value};

const SOURCE_PREFIX: &str = "gitlab-project:";
const ISSUE_PREFIX: &str = "gitlab-issue:";
const MERGE_REQUEST_PREFIX: &str = "gitlab-pr:";
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// A validated source payload. `raw_payload` retains legacy fields and unknown
/// properties so callers can preserve their exact decoded JSON representation.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceReference {
    pub project_id: String,
    pub host: Option<String>,
    pub connection_id: Option<String>,
    pub project_path: Option<String>,
    pub raw_payload: Value,
}

impl SourceReference {
    /// `Boolean(reference.host)` from the pinned reconciler, even for legacy payloads.
    pub fn has_host(&self) -> bool {
        self.raw_payload.get("host").is_some_and(js_truthy)
    }
}

/// A validated issue payload, including its complete source payload.
#[derive(Debug, Clone, PartialEq)]
pub struct IssueReference {
    pub source: SourceReference,
    pub issue_iid: u64,
    pub raw_payload: Value,
}

/// A validated canonical merge-request payload.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeRequestReference {
    /// The host as encoded in the token; consumers normalize it for comparison.
    pub host: String,
    pub project_id: u64,
    pub merge_request_iid: u64,
    pub raw_payload: Value,
}

/// Invalid input to an encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    NotObject,
    MissingLegacyIdentity,
    InvalidHost,
    MissingProjectId,
    MissingIssueIid,
}

/// Encode the v2 identity used when a provider lists a project.
pub fn encode_canonical_source_id(host: &str, project_id: &str) -> String {
    use crate::js_json::write_js_string;

    let host = normalize_gitlab_host(host);
    let mut json = String::with_capacity(36 + host.len() + project_id.len());
    json.push_str(r#"{"version":2,"host":"#);
    write_js_string(&host, &mut json);
    json.push_str(r#","projectId":"#);
    write_js_string(project_id, &mut json);
    json.push('}');
    encode_json(SOURCE_PREFIX, &json)
}

/// Encodes a legacy or canonical GitLab source ID.
///
/// Canonical payloads contain only v2 identity fields. Legacy payloads are
/// serialized as provided after requiring their legacy connection/path fields.
pub fn encode_source_id(reference: &Value) -> Result<String, EncodeError> {
    let fields = object_fields(reference)?;
    let host = canonical_host(fields.get("host"))?;
    let payload = match host {
        Some(host) => canonical_source(fields, host)?,
        None => {
            if !nonempty_string(fields.get("connectionId"))
                || !nonempty_string(fields.get("projectPath"))
            {
                return Err(EncodeError::MissingLegacyIdentity);
            }
            reference.clone()
        }
    };
    Ok(encode_prefixed(SOURCE_PREFIX, &payload))
}

/// Encodes a legacy or canonical GitLab issue ID.
pub fn encode_issue_reference(reference: &Value) -> Result<String, EncodeError> {
    let fields = object_fields(reference)?;
    let host = canonical_host(fields.get("host"))?;
    let payload = match host {
        Some(host) => {
            let project_id = fields
                .get("projectId")
                .cloned()
                .ok_or(EncodeError::MissingProjectId)?;
            let issue_iid = fields
                .get("issueIid")
                .cloned()
                .ok_or(EncodeError::MissingIssueIid)?;
            let mut result = Map::new();
            result.insert("version".to_owned(), Value::Number(Number::from(2)));
            result.insert(
                "host".to_owned(),
                Value::String(normalize_gitlab_host(host)),
            );
            result.insert("projectId".to_owned(), project_id);
            result.insert("issueIid".to_owned(), issue_iid);
            Value::Object(result)
        }
        None => {
            if !nonempty_string(fields.get("connectionId"))
                || !nonempty_string(fields.get("projectPath"))
            {
                return Err(EncodeError::MissingLegacyIdentity);
            }
            reference.clone()
        }
    };
    Ok(encode_prefixed(ISSUE_PREFIX, &payload))
}

/// Decodes and validates a source ID, returning its full JSON payload.
pub fn decode_source_id(value: &str) -> Option<SourceReference> {
    let raw_payload = decode_prefixed(value, SOURCE_PREFIX)?;
    validate_source(&raw_payload).then_some(())?;
    source_from_payload(raw_payload)
}

/// Decodes and validates an issue ID. Issue IDs must be positive safe integers.
pub fn decode_issue_reference(value: &str) -> Option<IssueReference> {
    let raw_payload = decode_prefixed(value, ISSUE_PREFIX)?;
    let fields = raw_payload.as_object()?;
    let source_valid = validate_source(&raw_payload);
    if !source_valid {
        return None;
    }
    let issue_iid = positive_safe_integer(fields.get("issueIid")?)?;
    Some(IssueReference {
        source: source_from_payload(raw_payload.clone())?,
        issue_iid,
        raw_payload,
    })
}

/// Decodes and validates a canonical v1 merge-request ID.
pub fn decode_merge_request_reference(value: &str) -> Option<MergeRequestReference> {
    let raw_payload = decode_prefixed(value, MERGE_REQUEST_PREFIX)?;
    let fields = raw_payload.as_object()?;
    if !is_js_number_equal(fields.get("version")?, 1.0) {
        return None;
    }
    let host = fields.get("host")?.as_str()?;
    if normalize_gitlab_host(host).is_empty() {
        return None;
    }
    let project_id = positive_safe_integer(fields.get("projectId")?)?;
    let merge_request_iid = positive_safe_integer(fields.get("mergeRequestIid")?)?;
    Some(MergeRequestReference {
        host: host.to_owned(),
        project_id,
        merge_request_iid,
        raw_payload,
    })
}

/// Matches the pinned integration's trim/lowercase/remove-one-trailing-dot rule.
pub fn normalize_gitlab_host(host: &str) -> String {
    let trimmed = host.trim_matches(crate::js_whitespace).to_lowercase();
    match trimmed.strip_suffix('.') {
        Some(host_without_dot) => host_without_dot.to_owned(),
        None => trimmed,
    }
}

fn canonical_source(fields: &Map<String, Value>, host: &str) -> Result<Value, EncodeError> {
    let project_id = fields
        .get("projectId")
        .cloned()
        .ok_or(EncodeError::MissingProjectId)?;
    let mut result = Map::new();
    result.insert("version".to_owned(), Value::Number(Number::from(2)));
    result.insert(
        "host".to_owned(),
        Value::String(normalize_gitlab_host(host)),
    );
    result.insert("projectId".to_owned(), project_id);
    Ok(Value::Object(result))
}

fn object_fields(value: &Value) -> Result<&Map<String, Value>, EncodeError> {
    value.as_object().ok_or(EncodeError::NotObject)
}
fn canonical_host(value: Option<&Value>) -> Result<Option<&str>, EncodeError> {
    value
        .filter(|value| js_truthy(value))
        .map(|value| value.as_str().ok_or(EncodeError::InvalidHost))
        .transpose()
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn nonempty_string(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|value| !value.is_empty())
}

pub(super) fn encode_prefixed(prefix: &str, payload: &Value) -> String {
    let mut json = String::new();
    crate::js_json::write_js_value(payload, &mut json);
    encode_json(prefix, &json)
}

fn encode_json(prefix: &str, json: &str) -> String {
    let mut encoded = prefix.to_owned();
    URL_SAFE_NO_PAD.encode_string(json.as_bytes(), &mut encoded);
    encoded
}

pub(super) fn decode_prefixed(value: &str, prefix: &str) -> Option<Value> {
    let encoded = value.strip_prefix(prefix)?;
    let bytes = decode_base64url(encoded);
    let json = String::from_utf8_lossy(&bytes);
    serde_json::from_str(&json).ok()
}

// Buffer.from(string, "base64url") accepts both alphabets, ignores non-alphabet
// characters and stops at the first "=". It takes the low byte of each UTF-16
// code unit, and discards unconsumed trailing bits.
fn decode_base64url(value: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(value.len() / 4 * 3);
    let mut pending = 0_u8;
    let mut bits = 0_u8;
    for unit in value.encode_utf16() {
        let [byte, _] = unit.to_le_bytes();
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        if bits == 0 {
            bits = 6;
        } else {
            bytes.push((pending << (8 - bits)) | (digit >> (bits - 2)));
            bits -= 2;
        }
        pending = digit;
    }
    bytes
}

fn validate_source(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    let Some(project_id) = fields.get("projectId").and_then(Value::as_str) else {
        return false;
    };
    if project_id.is_empty() {
        return false;
    }
    let canonical = fields
        .get("version")
        .is_some_and(|version| is_js_number_equal(version, 2.0))
        && fields
            .get("host")
            .and_then(Value::as_str)
            .is_some_and(|host| !normalize_gitlab_host(host).is_empty());
    let legacy =
        nonempty_string(fields.get("connectionId")) && nonempty_string(fields.get("projectPath"));
    canonical || legacy
}

fn source_from_payload(raw_payload: Value) -> Option<SourceReference> {
    let fields = raw_payload.as_object()?;
    let project_id = fields.get("projectId")?.as_str()?.to_owned();
    let host = fields
        .get("host")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let connection_id = fields
        .get("connectionId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let project_path = fields
        .get("projectPath")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(SourceReference {
        project_id,
        host,
        connection_id,
        project_path,
        raw_payload,
    })
}

fn positive_safe_integer(value: &Value) -> Option<u64> {
    let number = value.as_number()?.as_f64()?;
    (number.is_finite() && number > 0.0 && number.fract() == 0.0 && number <= MAX_SAFE_INTEGER)
        .then_some(number as u64)
}

fn is_js_number_equal(value: &Value, expected: f64) -> bool {
    value.as_number().and_then(Number::as_f64) == Some(expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn encode_source(value: &Value) -> String {
        encode_source_id(value).unwrap_or_default()
    }

    fn encode_issue(value: &Value) -> String {
        encode_issue_reference(value).unwrap_or_default()
    }

    fn encode_payload(prefix: &str, value: &Value) -> String {
        encode_prefixed(prefix, value)
    }

    #[test]
    fn encodes_canonical_source_and_issue_fields_in_legacy_source_order() {
        let source = json!({"host":" GITLAB.EXAMPLE.","projectId":"17","connectionId":"ignored","projectPath":"ignored"});
        let issue = json!({"host":" GITLAB.EXAMPLE.","projectId":"17","issueIid":23,"connectionId":"ignored"});
        assert_eq!(
            encode_source_id(&source),
            Ok("gitlab-project:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiZ2l0bGFiLmV4YW1wbGUiLCJwcm9qZWN0SWQiOiIxNyJ9".to_owned())
        );
        assert_eq!(
            encode_issue_reference(&issue),
            Ok("gitlab-issue:eyJ2ZXJzaW9uIjoyLCJob3N0IjoiZ2l0bGFiLmV4YW1wbGUiLCJwcm9qZWN0SWQiOiIxNyIsImlzc3VlSWlkIjoyM30".to_owned())
        );
        assert_eq!(
            decode_source_id(&encode_source(&source)).map(|r| r.raw_payload),
            Some(json!({"version":2,"host":"gitlab.example","projectId":"17"}))
        );
        assert_eq!(
            decode_issue_reference(&encode_issue(&issue)).map(|r| r.raw_payload),
            Some(json!({"version":2,"host":"gitlab.example","projectId":"17","issueIid":23}))
        );
    }

    #[test]
    fn preserves_valid_legacy_payload_properties_and_fields() {
        let legacy = json!({"connectionId":"conn","projectId":"17","projectPath":"group/project","custom":true});
        let legacy_issue = json!({"connectionId":"conn","projectId":"17","projectPath":"group/project","issueIid":23,"custom":true});
        let encoded = encode_source(&legacy);
        let decoded = decode_source_id(&encoded);
        assert_eq!(
            decoded.as_ref().map(|reference| &reference.raw_payload),
            Some(&legacy)
        );
        assert_eq!(
            decoded.and_then(|reference| reference.connection_id),
            Some("conn".to_owned())
        );
        assert_eq!(
            encode_issue_reference(&legacy_issue),
            Ok("gitlab-issue:eyJjb25uZWN0aW9uSWQiOiJjb25uIiwicHJvamVjdElkIjoiMTciLCJwcm9qZWN0UGF0aCI6Imdyb3VwL3Byb2plY3QiLCJpc3N1ZUlpZCI6MjMsImN1c3RvbSI6dHJ1ZX0".to_owned())
        );
        assert_eq!(
            decode_issue_reference(&encode_issue(&legacy_issue))
                .map(|reference| reference.raw_payload),
            Some(legacy_issue)
        );
    }

    #[test]
    fn validates_merge_request_shape_and_safe_integer_limits() {
        let valid =
            json!({"version":1,"host":" GITLAB.EXAMPLE.","projectId":17,"mergeRequestIid":23});
        assert_eq!(
            decode_merge_request_reference(&encode_payload(MERGE_REQUEST_PREFIX, &valid)).map(
                |reference| (
                    reference.host,
                    reference.project_id,
                    reference.merge_request_iid
                )
            ),
            Some((" GITLAB.EXAMPLE.".to_owned(), 17, 23))
        );
        let safe_maximum = json!({
            "version": 1,
            "host": "gitlab.example",
            "projectId": 9007199254740991u64,
            "mergeRequestIid": 9007199254740991u64
        });
        assert_eq!(
            decode_merge_request_reference(&encode_payload(MERGE_REQUEST_PREFIX, &safe_maximum))
                .map(|reference| (reference.project_id, reference.merge_request_iid)),
            Some((9_007_199_254_740_991, 9_007_199_254_740_991))
        );
        for invalid in [
            json!({"version":1,"host":"gitlab.example","projectId":9007199254740992u64,"mergeRequestIid":23}),
            json!({"version":1,"host":"gitlab.example","projectId":17,"mergeRequestIid":1.5}),
            json!({"version":2,"host":"gitlab.example","projectId":17,"mergeRequestIid":23}),
            json!({"version":1,"host":".","projectId":17,"mergeRequestIid":23}),
        ] {
            assert_eq!(
                decode_merge_request_reference(&encode_payload(MERGE_REQUEST_PREFIX, &invalid)),
                None
            );
        }
    }

    #[test]
    fn rejects_invalid_source_and_issue_payloads() {
        for invalid in [
            json!({"version":2,"host":"gitlab.example","projectId":""}),
            json!({"version":2,"host":".","projectId":"17"}),
            json!({"connectionId":"conn","projectId":"17"}),
            json!(["not", "an", "object"]),
        ] {
            assert_eq!(
                decode_source_id(&encode_payload(SOURCE_PREFIX, &invalid)),
                None
            );
            assert_eq!(
                decode_issue_reference(&encode_payload(ISSUE_PREFIX, &invalid)),
                None
            );
        }
        for issue_iid in [json!(0), json!(-1), json!(1.25), json!(9007199254740992u64)] {
            let invalid =
                json!({"version":2,"host":"gitlab.example","projectId":"17","issueIid":issue_iid});
            assert_eq!(
                decode_issue_reference(&encode_payload(ISSUE_PREFIX, &invalid)),
                None
            );
        }
    }

    #[test]
    fn node_base64url_padding_alphabets_and_ignored_code_units() {
        let value =
            json!({"version":2,"host":"gitlab.example","projectId":"17","extra":"\u{ffff}"});
        let unpadded = encode_payload(SOURCE_PREFIX, &value);
        let body = unpadded.trim_start_matches(SOURCE_PREFIX);
        let with_padding = format!("{SOURCE_PREFIX}{body}==");
        let standard_alphabet = body.replace('-', "+").replace('_', "/");
        assert_eq!(
            decode_source_id(&with_padding).map(|reference| reference.project_id),
            Some("17".to_owned())
        );
        assert_eq!(
            decode_source_id(&format!("{SOURCE_PREFIX}{standard_alphabet}"))
                .map(|reference| reference.project_id),
            Some("17".to_owned())
        );
        assert_eq!(
            decode_source_id(&format!("{SOURCE_PREFIX}{body}!")),
            decode_source_id(&unpadded)
        );
        assert_eq!(decode_base64url("YR"), b"a");
        assert_eq!(decode_base64url("\u{0159}Q"), b"a");
        assert_eq!(decode_base64url("YQ\u{013D}abc"), b"a");
        assert!(decode_base64url("Y😀Q").is_empty());
        assert_eq!(decode_source_id("gitlab-other:abcd"), None);
    }

    #[test]
    fn normalizes_host_with_javascript_whitespace_and_only_one_dot() {
        assert_eq!(
            normalize_gitlab_host("\u{feff} GITLAB.EXAMPLE.. \u{a0}"),
            "gitlab.example."
        );
    }
}
