//! A board's transition policy as the rules call it, its verdict, and how its failures
//! are reported (`ruleFailure`, `boardTransitionPolicyResultSchema`).

use serde_json::{Map, Value, json};

use super::store::WorkItem;

/// The longest reason a policy may reject with, in UTF-16 code units.
pub const MAX_POLICY_REASON: usize = 512;

/// What a policy sees of the move it judges.
pub struct PolicyContext<'a> {
    pub item: &'a WorkItem,
    pub board: &'a str,
    pub from_stage: Option<&'a str>,
    pub to_stage: &'a str,
    pub initial_entry: bool,
    pub reenter: bool,
    pub is_human_transition: bool,
    pub plan_approved: bool,
    pub plans_auto_approved: bool,
}

/// A policy's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyVerdict {
    Allow,
    Reject { code: String, reason: String },
}

/// Why a policy produced no verdict: it threw, or it ran past the rule timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleFailure {
    Error(String),
    Timeout,
}

/// A board's transition policy.
pub trait TransitionPolicy {
    fn evaluate(&self, context: &PolicyContext<'_>) -> Result<PolicyVerdict, RuleFailure>;
}

/// The zod issue message for a reject reason outside `1..=512` UTF-16 units, as the failure
/// `Factory rule failed:` carries it. `None` when the reason is valid.
pub fn reason_failure(reason: &str) -> Option<String> {
    let length = reason.encode_utf16().count();
    let (code, bound, limit, message) = if length > MAX_POLICY_REASON {
        (
            "too_big",
            "maximum",
            MAX_POLICY_REASON,
            format!("Too big: expected string to have <={MAX_POLICY_REASON} characters"),
        )
    } else if length == 0 {
        (
            "too_small",
            "minimum",
            1,
            "Too small: expected string to have >=1 characters".to_owned(),
        )
    } else {
        return None;
    };
    let mut issue = Map::new();
    issue.insert("origin".to_owned(), json!("string"));
    issue.insert("code".to_owned(), json!(code));
    issue.insert(bound.to_owned(), json!(limit));
    issue.insert("inclusive".to_owned(), json!(true));
    issue.insert("path".to_owned(), json!(["reason"]));
    issue.insert("message".to_owned(), json!(message));
    let issues = Value::Array(vec![Value::Object(issue)]);
    serde_json::to_string_pretty(&issues).ok()
}
