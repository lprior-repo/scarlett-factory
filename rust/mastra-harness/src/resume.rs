//! Rejections the original raises before it resumes a parked tool call.
//!
//! Messages are the original's, verbatim: the route renders `message` as its error body.
//! `method` is the original's method name (`resumeStream`, `resumeGenerate`) or
//! `sendToolApproval`.

use serde_json::Value;
use std::fmt;

/// A resume or send refused before anything runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeRejection {
    pub code: &'static str,
    pub message: String,
}

impl fmt::Display for ResumeRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Whether a resume may proceed on the suspended calls. Without a tool call id the original
/// does not check the target at all.
pub fn target_is_suspended(suspended_tool_call_ids: &[&str], tool_call_id: Option<&str>) -> bool {
    tool_call_id.is_none_or(|id| suspended_tool_call_ids.contains(&id))
}

/// The target tool call is not suspended, and the run cannot be waited on for it.
pub fn tool_call_not_suspended(agent: &str, method: &str, tool_call_id: &str) -> ResumeRejection {
    ResumeRejection {
        code: "AGENT_RESUME_TOOL_CALL_NOT_SUSPENDED",
        message: format!(
            "Agent \"{agent}\" {method}() cannot resume tool call \"{tool_call_id}\" because it is not suspended."
        ),
    }
}

/// Resume data fails the suspended tool's `resumeSchema`. `validation` is the schema's message.
pub fn invalid_resume_data(
    agent: &str,
    method: &str,
    tool_name: &str,
    validation: &str,
) -> ResumeRejection {
    ResumeRejection {
        code: "AGENT_RESUME_INVALID_DATA",
        message: format!(
            "Agent \"{agent}\" {method}() received resume data that does not match the resumeSchema of tool \"{tool_name}\". The run is still suspended. {validation}"
        ),
    }
}

/// `sendToolApproval` with custom resume data on an approval-gated call: the data must be a
/// non-null, non-array object, because the approval flag is merged into it. Absent data passes.
pub fn send_resume_data_must_be_object(
    agent: &str,
    approval_gated: bool,
    resume_data: Option<&Value>,
) -> Result<(), ResumeRejection> {
    match resume_data {
        Some(data) if approval_gated && !data.is_object() => Err(ResumeRejection {
            code: "AGENT_SEND_TOOL_APPROVAL_INVALID_RESUME_DATA",
            message: format!(
                "Agent \"{agent}\" sendToolApproval() requires custom resumeData to be a non-null object for an approval-gated tool call."
            ),
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn not_suspended_message_is_the_originals() {
        let rejection = tool_call_not_suspended("oracle", "resumeStream", "call_1");
        assert_eq!(rejection.code, "AGENT_RESUME_TOOL_CALL_NOT_SUSPENDED");
        assert_eq!(
            rejection.message,
            "Agent \"oracle\" resumeStream() cannot resume tool call \"call_1\" because it is not suspended."
        );
    }

    #[test]
    fn invalid_resume_data_keeps_the_schema_message_last() {
        let rejection = invalid_resume_data("oracle", "resumeGenerate", "ask_user", "answer: required");
        assert_eq!(rejection.code, "AGENT_RESUME_INVALID_DATA");
        assert_eq!(
            rejection.message,
            "Agent \"oracle\" resumeGenerate() received resume data that does not match the resumeSchema of tool \"ask_user\". The run is still suspended. answer: required"
        );
    }

    #[test]
    fn target_check_skips_when_no_tool_call_id_is_given() {
        assert!(target_is_suspended(&[], None));
        assert!(target_is_suspended(&["call_1"], Some("call_1")));
        assert!(!target_is_suspended(&["call_1"], Some("call_2")));
        assert!(!target_is_suspended(&[], Some("call_1")));
    }

    #[test]
    fn send_guard_requires_an_object_only_for_gated_calls_with_data() {
        assert_eq!(send_resume_data_must_be_object("oracle", true, None), Ok(()));
        assert_eq!(send_resume_data_must_be_object("oracle", true, Some(&json!({"a": 1}))), Ok(()));
        assert_eq!(send_resume_data_must_be_object("oracle", false, Some(&json!("yes"))), Ok(()));
        for bad in [json!(null), json!([1]), json!("yes"), json!(3)] {
            let rejection = send_resume_data_must_be_object("oracle", true, Some(&bad));
            let err = rejection.err().map(|e| e.code);
            assert_eq!(err, Some("AGENT_SEND_TOOL_APPROVAL_INVALID_RESUME_DATA"), "{bad}");
        }
    }
}
