//! Board transition policy results, validated the way `boards/transition-policy.js` (zod) does:
//! strict objects, a closed triage-type and reject-code set, and a trimmed 1..=512 code-point reason.

use serde::Serialize;
use serde_json::{Map, Value};

/// `FACTORY_TRIAGE_TYPES` from the factory contract.
pub const TRIAGE_TYPES: [&str; 11] = [
    "bug",
    "feature request",
    "docs",
    "question/support",
    "maintenance",
    "duplicate",
    "resolved",
    "invalid",
    "spam",
    "out-of-scope",
    "other",
];

const REJECT_CODES: [&str; 9] = [
    "forbidden",
    "invalid_transition",
    "missing_binding",
    "stale",
    "timeout",
    "rule_error",
    "causal_depth_exceeded",
    "repeated_transition",
    "approval_required",
];

const MAX_REASON_LENGTH: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum TransitionPolicyResult {
    Allow {
        #[serde(rename = "triageType", skip_serializing_if = "Option::is_none")]
        triage_type: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        accept: Option<bool>,
    },
    Reject {
        code: String,
        reason: String,
    },
}

/// The policy result did not match the schema (zod would reject it).
#[derive(Debug, PartialEq, Eq)]
pub struct InvalidPolicyResult;

impl std::fmt::Display for InvalidPolicyResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid board transition policy result")
    }
}

impl std::error::Error for InvalidPolicyResult {}

/// Validates a policy result. `None` (an undefined result) is accepted and means "no policy";
/// JSON `null` and anything else that fails the schema is an error.
pub fn parse_policy_result(
    value: Option<&Value>,
) -> Result<Option<TransitionPolicyResult>, InvalidPolicyResult> {
    let Some(value) = value else {
        return Ok(None);
    };
    let object = value.as_object().ok_or(InvalidPolicyResult)?;
    match object.get("type").and_then(Value::as_str) {
        Some("allow") => parse_allow(object).map(Some),
        Some("reject") => parse_reject(object).map(Some),
        _ => Err(InvalidPolicyResult),
    }
}

fn parse_allow(object: &Map<String, Value>) -> Result<TransitionPolicyResult, InvalidPolicyResult> {
    strict(object, &["type", "triageType", "accept"])?;
    let triage_type = match object.get("triageType") {
        None => None,
        Some(Value::String(name)) if TRIAGE_TYPES.contains(&name.as_str()) => Some(name.clone()),
        Some(_) => return Err(InvalidPolicyResult),
    };
    let accept = match object.get("accept") {
        None => None,
        Some(Value::Bool(true)) => Some(true),
        Some(_) => return Err(InvalidPolicyResult),
    };
    Ok(TransitionPolicyResult::Allow {
        triage_type,
        accept,
    })
}

fn parse_reject(
    object: &Map<String, Value>,
) -> Result<TransitionPolicyResult, InvalidPolicyResult> {
    strict(object, &["type", "code", "reason"])?;
    let code = object
        .get("code")
        .and_then(Value::as_str)
        .filter(|code| REJECT_CODES.contains(code))
        .ok_or(InvalidPolicyResult)?;
    let reason = object
        .get("reason")
        .and_then(Value::as_str)
        .ok_or(InvalidPolicyResult)?;
    let reason = trim_js(reason);
    // zod 4 counts code points for string min/max, not UTF-16 units.
    let length = reason.chars().count();
    if length == 0 || length > MAX_REASON_LENGTH {
        return Err(InvalidPolicyResult);
    }
    Ok(TransitionPolicyResult::Reject {
        code: code.to_owned(),
        reason: reason.to_owned(),
    })
}

fn strict(object: &Map<String, Value>, allowed: &[&str]) -> Result<(), InvalidPolicyResult> {
    if object.keys().all(|key| allowed.contains(&key.as_str())) {
        Ok(())
    } else {
        Err(InvalidPolicyResult)
    }
}

/// `String.prototype.trim`: WhiteSpace and LineTerminator code points. Unlike `char::is_whitespace`
/// it keeps U+0085 and U+180E and strips U+FEFF.
fn trim_js(text: &str) -> &str {
    text.trim_matches(|c: char| {
        matches!(
            c,
            '\u{0009}'
                | '\u{000A}'
                | '\u{000B}'
                | '\u{000C}'
                | '\u{000D}'
                | '\u{0020}'
                | '\u{00A0}'
                | '\u{1680}'
                | '\u{2000}'
                ..='\u{200A}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202F}'
                    | '\u{205F}'
                    | '\u{3000}'
                    | '\u{FEFF}'
        )
    })
}
