//! Rejections the original raises before it resumes a parked tool call.
//!
//! Messages are the original's, verbatim: the route renders `message` as its error body.
//! `method` is the original's method name (`resumeStream`, `resumeGenerate`) or
//! `sendToolApproval`.

use serde_json::{Value, json};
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

/// The original's answer to a persisted tool approval, decided in the route's check order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalReply {
    Accepted,
    Rejected(&'static str),
}

impl ApprovalReply {
    /// The route's JSON body. The route answers 200 with it whether or not the approval landed.
    pub fn body(self) -> Value {
        match self {
            Self::Accepted => json!({"ok": true}),
            Self::Rejected(reason) => json!({"ok": false, "reason": reason}),
        }
    }
}

/// The original's tool-approval route, for a call that is not armed on the live session.
/// `armed` is the session's `approval.isArmed()` without a tool call id.
pub fn persisted_approval_reply(armed: bool, has_persisted: bool, claimed: bool) -> ApprovalReply {
    if !has_persisted {
        return ApprovalReply::Rejected(if armed {
            "stale_tool_call"
        } else {
            "not_pending"
        });
    }
    if !claimed {
        return ApprovalReply::Rejected("not_pending");
    }
    ApprovalReply::Accepted
}

/// What an accepted persisted approval sends the model. An approval resumes the suspended
/// step silently (`None`); a decline answers the call with the original's refusal output.
pub fn approval_follow_up(approved: bool) -> Option<&'static str> {
    if approved {
        None
    } else {
        Some(DECLINED_OUTPUT)
    }
}

/// The refusal a declined call answers with: the output the model reads for it.
pub const DECLINED_OUTPUT: &str = "Tool call was not approved by the user";

#[cfg(test)]
mod tests {
    use super::*;
    use mastra_sessions::suspended_runs::approval_calls;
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
        let rejection =
            invalid_resume_data("oracle", "resumeGenerate", "ask_user", "answer: required");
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
        assert_eq!(
            send_resume_data_must_be_object("oracle", true, None),
            Ok(())
        );
        assert_eq!(
            send_resume_data_must_be_object("oracle", true, Some(&json!({"a": 1}))),
            Ok(())
        );
        assert_eq!(
            send_resume_data_must_be_object("oracle", false, Some(&json!("yes"))),
            Ok(())
        );
        for bad in [json!(null), json!([1]), json!("yes"), json!(3)] {
            let rejection = send_resume_data_must_be_object("oracle", true, Some(&bad));
            let err = rejection.err().map(|e| e.code);
            assert_eq!(
                err,
                Some("AGENT_SEND_TOOL_APPROVAL_INVALID_RESUME_DATA"),
                "{bad}"
            );
        }
    }

    #[test]
    fn persisted_reply_checks_in_the_routes_order() {
        assert_eq!(
            persisted_approval_reply(true, false, true),
            ApprovalReply::Rejected("stale_tool_call")
        );
        assert_eq!(
            persisted_approval_reply(false, false, true),
            ApprovalReply::Rejected("not_pending")
        );
        assert_eq!(
            persisted_approval_reply(false, true, false),
            ApprovalReply::Rejected("not_pending")
        );
        assert_eq!(
            persisted_approval_reply(false, true, true),
            ApprovalReply::Accepted
        );
    }

    #[test]
    fn reply_bodies_are_the_routes_json() {
        assert_eq!(ApprovalReply::Accepted.body(), json!({"ok": true}));
        assert_eq!(
            ApprovalReply::Rejected("not_pending").body(),
            json!({"ok": false, "reason": "not_pending"})
        );
    }

    /// The recorded approve step of each park case, replayed through the pure reader and the
    /// route's reply. The original's route answers 200 `{"ok": true}` for a persisted approval
    /// (`routes-BZIBhu2P.mjs`, AGENT_CONTROLLER_TOOL_APPROVAL_ROUTE). The recording has no claim
    /// state, so the replay assumes the approval was unclaimed.
    #[test]
    fn recorded_silent_approve_replays_to_the_originals_ok_true()
    -> Result<(), Box<dyn std::error::Error>> {
        let recorded: Value = serde_json::from_str(include_str!(
            "../../parity/harness-recorder/fixtures/park-approval-resume.json"
        ))?;
        let cases = recorded["cases"]
            .as_array()
            .ok_or("cases is not an array")?;
        assert!(!cases.is_empty());
        for case in cases {
            let approve = case["steps"]
                .as_array()
                .ok_or("steps is not an array")?
                .iter()
                .find(|step| step["action"] == "approve")
                .ok_or("no approve step")?;
            assert!(approve["error"].is_null(), "recorded approve must not fail");
            let tool_call_id = case["events"]
                .as_array()
                .ok_or("events is not an array")?
                .iter()
                .rev()
                .find(|event| event["type"] == "tool_approval_required")
                .and_then(|event| event["toolCallId"].as_str())
                .ok_or("no tool_approval_required event")?;
            let gated: Vec<String> = case["parkedRows"]
                .as_array()
                .ok_or("parkedRows is not an array")?
                .iter()
                .flat_map(|row| approval_calls(&row["snapshot"]))
                .map(|call| call.tool_call_id)
                .collect();
            let gated: Vec<&str> = gated.iter().map(String::as_str).collect();
            assert!(target_is_suspended(&gated, Some(tool_call_id)));
            let reply = persisted_approval_reply(false, gated.contains(&tool_call_id), true);
            assert_eq!(reply.body(), json!({"ok": true}));
        }
        Ok(())
    }

    /// Recorded decline (`park-decline-resume.json`): the route answers ok:true and the model
    /// receives one `function_call_output` for the parked call with the original's refusal text.
    #[test]
    fn recorded_decline_posts_the_original_refusal_output()
    -> Result<(), Box<dyn std::error::Error>> {
        let recorded: Value = serde_json::from_str(include_str!(
            "../../parity/harness-recorder/fixtures/park-decline-resume.json"
        ))?;
        let cases = recorded["cases"]
            .as_array()
            .ok_or("cases is not an array")?;
        assert!(!cases.is_empty());
        for case in cases {
            let decline = case["steps"]
                .as_array()
                .ok_or("steps is not an array")?
                .iter()
                .find(|step| step["action"] == "decline")
                .ok_or("no decline step")?;
            assert!(decline["error"].is_null(), "recorded decline must not fail");
            let tool_call_id = case["events"]
                .as_array()
                .ok_or("events is not an array")?
                .iter()
                .rev()
                .find(|event| event["type"] == "tool_approval_required")
                .and_then(|event| event["toolCallId"].as_str())
                .ok_or("no tool_approval_required event")?;
            let gated: Vec<String> = case["parkedRows"]
                .as_array()
                .ok_or("parkedRows is not an array")?
                .iter()
                .flat_map(|row| approval_calls(&row["snapshot"]))
                .map(|call| call.tool_call_id)
                .collect();
            let gated: Vec<&str> = gated.iter().map(String::as_str).collect();
            assert!(target_is_suspended(&gated, Some(tool_call_id)));
            let reply = persisted_approval_reply(false, gated.contains(&tool_call_id), true);
            assert_eq!(reply.body(), json!({"ok": true}));

            let follow_up = approval_follow_up(false).ok_or("decline must answer the call")?;
            let posted = case["providerRequests"]
                .as_array()
                .ok_or("providerRequests is not an array")?
                .last()
                .and_then(|request| request["input"].as_array())
                .and_then(|input| input.last())
                .ok_or("no follow-up input")?;
            assert_eq!(posted["type"], "function_call_output");
            assert_eq!(posted["call_id"], tool_call_id);
            assert_eq!(posted["output"], follow_up);
        }
        Ok(())
    }

    #[test]
    fn approval_resumes_silently_and_decline_answers() {
        assert_eq!(approval_follow_up(true), None);
        assert_eq!(
            approval_follow_up(false),
            Some("Tool call was not approved by the user")
        );
    }
}
