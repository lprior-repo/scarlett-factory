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

/// Tool call ids on approval-gated suspensions in one stored workflow snapshot, in step order.
///
/// Mirrors the original's `#getSuspendedToolCalls` (run-registry-CCh16a_c.js:93046-93079): each
/// suspended step's payload contributes its `requireToolApproval` call, or a `type: "approval"`
/// payload's call. Foreach iterations replace the step payload when any are suspended. Calls
/// without an id are dropped, since an approval can only target a known id.
pub fn approval_gated_tool_call_ids(snapshot: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    let Some(context) = snapshot.get("context").and_then(Value::as_object) else {
        return ids;
    };
    for step in context.values() {
        if step.get("status").and_then(Value::as_str) != Some("suspended") {
            continue;
        }
        let Some(payload) = step.get("suspendPayload").filter(|value| value.is_object()) else {
            continue;
        };
        let iterations = suspended_foreach_payloads(payload);
        if iterations.is_empty() {
            push_gated_id(payload, &mut ids);
        } else {
            iterations
                .iter()
                .for_each(|iteration| push_gated_id(iteration, &mut ids));
        }
    }
    ids
}

fn suspended_foreach_payloads(payload: &Value) -> Vec<&Value> {
    let Some(output) = payload
        .get("__workflow_meta")
        .and_then(|meta| meta.get("foreachOutput"))
    else {
        return Vec::new();
    };
    let entries: Vec<&Value> = match output {
        Value::Array(items) => items.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => Vec::new(),
    };
    entries
        .into_iter()
        .filter(|entry| entry.get("status").and_then(Value::as_str) == Some("suspended"))
        .filter_map(|entry| {
            entry
                .get("suspendPayload")
                .filter(|value| value.is_object())
        })
        .collect()
}

fn push_gated_id(payload: &Value, ids: &mut Vec<String>) {
    let call = match (payload.get("requireToolApproval"), payload.get("type")) {
        (Some(call), _) if call.is_object() => call,
        (_, Some(kind)) if kind.as_str() == Some("approval") => payload,
        _ => return,
    };
    if let Some(id) = call.get("toolCallId").and_then(Value::as_str) {
        ids.push(id.to_owned());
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
    fn reads_the_gated_call_from_a_parked_approval_snapshot() {
        let snapshot = json!({
            "context": {
                "input": {"agentId": "oracle-agent"},
                "executionWorkflow": {
                    "status": "suspended",
                    "suspendPayload": {
                        "__agentId": "oracle-agent",
                        "requireToolApproval": {
                            "toolCallId": "call_6d63b77f348be2df829e",
                            "toolName": "submit_plan",
                            "args": {"path": "plans/a.md", "plan": "Do the thing"}
                        }
                    }
                }
            }
        });
        assert_eq!(
            approval_gated_tool_call_ids(&snapshot),
            vec!["call_6d63b77f348be2df829e".to_owned()]
        );
    }

    #[test]
    fn ignores_steps_that_are_not_suspended_and_plain_suspensions() {
        let snapshot = json!({
            "context": {
                "done": {"status": "success", "suspendPayload": {"requireToolApproval": {"toolCallId": "call_1"}}},
                "ask": {"status": "suspended", "suspendPayload": {"toolCallId": "call_2", "toolName": "ask_user"}}
            }
        });
        assert!(approval_gated_tool_call_ids(&snapshot).is_empty());
    }

    #[test]
    fn foreach_iterations_replace_the_step_payload() {
        let snapshot = json!({
            "context": {
                "loop": {
                    "status": "suspended",
                    "suspendPayload": {
                        "requireToolApproval": {"toolCallId": "outer"},
                        "__workflow_meta": {"foreachOutput": [
                            {"status": "success"},
                            {"status": "suspended", "suspendPayload": {"type": "approval", "toolCallId": "item_1"}},
                            {"status": "suspended", "suspendPayload": {"requireToolApproval": {"toolCallId": "item_2"}}}
                        ]}
                    }
                }
            }
        });
        assert_eq!(
            approval_gated_tool_call_ids(&snapshot),
            vec!["item_1".to_owned(), "item_2".to_owned()]
        );
    }

    #[test]
    fn calls_without_an_id_are_not_approvable() {
        let snapshot = json!({
            "context": {"step": {"status": "suspended", "suspendPayload": {"requireToolApproval": {"toolName": "x"}}}}
        });
        assert!(approval_gated_tool_call_ids(&snapshot).is_empty());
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
                .flat_map(|row| approval_gated_tool_call_ids(&row["snapshot"]))
                .collect();
            let gated: Vec<&str> = gated.iter().map(String::as_str).collect();
            assert!(target_is_suspended(&gated, Some(tool_call_id)));
            let reply = persisted_approval_reply(false, gated.contains(&tool_call_id), true);
            assert_eq!(reply.body(), json!({"ok": true}));
        }
        Ok(())
    }
}
