//! Rejections the original raises before it resumes a parked tool call.
//!
//! Messages are the original's, verbatim: the route renders `message` as its error body.
//! `method` is the original's method name (`resumeStream`, `resumeGenerate`) or
//! `sendToolApproval`.

use mastra_sessions::suspended_runs::suspended_tool_calls;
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

/// The tool whose resume data this port checks. Its `resumeSchema` is `string | string[]`.
pub const REQUEST_ACCESS: &str = "request_access";

/// The original's answer to resuming a run that started without a controller session: no model
/// selection can be resolved.
pub const NO_MODEL_ERROR: &str = "No model available: this run started without a controller session context, so no model selection could be resolved.";

/// The data a resume sends for `method`. The stream route sends `"yes"` or `"n"`; the generate
/// route sends `{approved}`, plus `reason` on a decline that gives one.
pub fn resume_data(method: &str, approved: bool, reason: Option<&str>) -> Value {
    match method {
        "resumeStream" => Value::String(if approved { "yes" } else { "n" }.to_owned()),
        _ => {
            let mut data = json!({"approved": approved});
            if let (false, Some(reason)) = (approved, reason) {
                data["reason"] = json!(reason);
            }
            data
        }
    }
}

/// The validation message when resume data fails `request_access`'s `resumeSchema`, else `None`.
pub fn request_access_resume_error(data: &Value) -> Option<String> {
    let valid = match data {
        Value::String(_) => true,
        Value::Array(items) => items.iter().all(Value::is_string),
        _ => false,
    };
    if valid {
        return None;
    }
    Some(format!(
        "Tool input validation failed for {REQUEST_ACCESS}. Please fix the following errors and try again:\n- root: Invalid input\n\nProvided arguments: {}",
        truncate_utf16(&serde_json::to_string_pretty(data).unwrap_or_default(), 200)
    ))
}

/// The tool name of the suspended call with `tool_call_id` across the stored snapshots.
pub fn suspended_tool_name(snapshots: &[Value], tool_call_id: &str) -> Option<String> {
    snapshots
        .iter()
        .flat_map(suspended_tool_calls)
        .find(|call| call.tool_call_id.as_deref() == Some(tool_call_id))
        .and_then(|call| call.tool_name)
}

/// Cuts `text` to at most `limit` UTF-16 units and marks the cut. A character that would cross
/// the limit is left out.
fn truncate_utf16(text: &str, limit: usize) -> String {
    let mut units = 0;
    for (index, character) in text.char_indices() {
        units += character.len_utf16();
        if units > limit {
            return format!("{}... (truncated)", &text[..index]);
        }
    }
    text.to_owned()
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

/// What an accepted persisted (post-restart) approval does. The original re-parks the same call
/// without running it and without a model call; a decline posts the refusal to the model.
/// Recorded in `park-approval-cold.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersistedFollowUp {
    RePark,
    Refuse(&'static str),
}

pub fn persisted_follow_up(approved: bool) -> PersistedFollowUp {
    if approved {
        PersistedFollowUp::RePark
    } else {
        PersistedFollowUp::Refuse(DECLINED_OUTPUT)
    }
}

/// The output an approved call answers with once it runs, as the original returns it.
/// `submit_plan` answers at approval; `ask_user` answers with the user's `answer`. Recorded in
/// `park-approval-resume.json`. Rendered as `ToolOutput::Json`, whose text is this object.
pub fn approved_output(tool_name: &str, answer: Option<&str>) -> Option<Value> {
    match (tool_name, answer) {
        ("submit_plan", _) => Some(json!({
            "content": "Plan approved. Proceed with implementation following the approved plan.",
            "isError": false,
            "submittedPlan": {"action": "approved"},
            "toolId": "submit_plan",
        })),
        ("ask_user", Some(answer)) => Some(json!({
            "content": format!("User answered: {answer}"),
            "isError": false,
        })),
        _ => None,
    }
}

/// The refusal a declined call answers with: the output the model reads for it.
pub const DECLINED_OUTPUT: &str = "Tool call was not approved by the user";

/// What storage holds for a resume's `runId`: the suspended workflow snapshots that carry it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoredRun {
    /// No suspended snapshot carries the run id.
    NotSuspended,
    /// At least one suspended snapshot. `suspended_tool_call_ids` are the ids of every call parked
    /// across them (approval-gated and self-suspended), in step order. Calls with no id are absent.
    Suspended {
        suspended_tool_call_ids: Vec<String>,
    },
}

/// Classifies the suspended snapshots stored under a run id.
pub fn stored_run(snapshots: &[Value]) -> StoredRun {
    if snapshots.is_empty() {
        return StoredRun::NotSuspended;
    }
    StoredRun::Suspended {
        suspended_tool_call_ids: snapshots
            .iter()
            .flat_map(suspended_tool_calls)
            .filter_map(|call| call.tool_call_id)
            .collect(),
    }
}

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

    /// The route gate for a parked case: the call is suspended and its approval is persisted.
    /// The route answers 200 `{"ok": true}` (`routes-BZIBhu2P.mjs`, AGENT_CONTROLLER_TOOL_APPROVAL_ROUTE).
    /// The recording has no claim state, so the replay assumes the approval was unclaimed.
    fn assert_route_accepts(
        case: &Value,
        tool_call_id: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let gated = gated_ids(case)?;
        let gated: Vec<&str> = gated.iter().map(String::as_str).collect();
        assert!(target_is_suspended(&gated, Some(tool_call_id)));
        let reply = persisted_approval_reply(false, gated.contains(&tool_call_id), true);
        assert_eq!(reply.body(), json!({"ok": true}));
        Ok(())
    }

    /// Recorded hot approve (`park-approval-resume.json`): the route accepts, and the parked call
    /// answers with `approved_output`, which is the output the model reads back for it.
    #[test]
    fn recorded_hot_approve_resumes_the_call_with_its_output()
    -> Result<(), Box<dyn std::error::Error>> {
        let recorded: Value = serde_json::from_str(include_str!(
            "../../parity/harness-recorder/fixtures/park-approval-resume.json"
        ))?;
        let cases = recorded["cases"]
            .as_array()
            .ok_or("cases is not an array")?;
        assert!(!cases.is_empty());
        for case in cases {
            assert!(
                find_step(case, "approve")?["error"].is_null(),
                "recorded approve must not fail"
            );
            let tool_call_id = approval_call_id(case)?;
            assert_route_accepts(case, tool_call_id)?;
            let name = call_name(case, tool_call_id)?;
            let output = parsed_output(case, tool_call_id)?;
            let answer = output["content"]
                .as_str()
                .and_then(|content| content.strip_prefix("User answered: "));
            assert_eq!(approved_output(name, answer), Some(output));
        }
        Ok(())
    }

    /// Recorded hot decline (`park-decline-resume.json`): the route accepts, and the model reads
    /// the refusal as the parked call's output.
    #[test]
    fn recorded_hot_decline_resumes_the_call_with_the_refusal()
    -> Result<(), Box<dyn std::error::Error>> {
        let recorded: Value = serde_json::from_str(include_str!(
            "../../parity/harness-recorder/fixtures/park-decline-resume.json"
        ))?;
        let cases = recorded["cases"]
            .as_array()
            .ok_or("cases is not an array")?;
        assert!(!cases.is_empty());
        for case in cases {
            assert!(
                find_step(case, "decline")?["error"].is_null(),
                "recorded decline must not fail"
            );
            let tool_call_id = approval_call_id(case)?;
            assert_route_accepts(case, tool_call_id)?;
            assert_eq!(parsed_raw_output(case, tool_call_id)?, DECLINED_OUTPUT);
        }
        Ok(())
    }

    /// Recorded cold follow-ups (`park-approval-cold.json`). An approve after a restart re-parks
    /// the same call: no model call and no `tool_end`. A decline after a restart posts the refusal.
    #[test]
    fn recorded_cold_follow_ups_reapprove_by_reparking_and_decline_by_refusing()
    -> Result<(), Box<dyn std::error::Error>> {
        let recorded: Value = serde_json::from_str(include_str!(
            "../../parity/harness-recorder/fixtures/park-approval-cold.json"
        ))?;
        let cases = recorded["cases"]
            .as_array()
            .ok_or("cases is not an array")?;
        assert!(!cases.is_empty());
        for case in cases {
            let tool_call_id = approval_call_id(case)?;
            let approved = find_step(case, "approve").is_ok();
            match persisted_follow_up(approved) {
                PersistedFollowUp::RePark => {
                    let requests = case["providerRequests"]
                        .as_array()
                        .ok_or("providerRequests is not an array")?;
                    assert_eq!(requests.len(), 1, "a re-park makes no model call");
                    let events = case["events"].as_array().ok_or("events is not an array")?;
                    assert!(events.iter().all(|event| event["type"] != "tool_end"));
                    assert_eq!(
                        events.last().map(|event| &event["type"]),
                        Some(&json!("tool_approval_required"))
                    );
                }
                PersistedFollowUp::Refuse(refusal) => {
                    assert_eq!(parsed_raw_output(case, tool_call_id)?, refusal);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn approved_output_is_the_originals_per_tool() {
        assert_eq!(
            approved_output("submit_plan", None).map(|output| output["toolId"].clone()),
            Some(json!("submit_plan"))
        );
        assert_eq!(
            approved_output("ask_user", Some("Blue")),
            Some(json!({"content": "User answered: Blue", "isError": false}))
        );
        assert_eq!(approved_output("ask_user", None), None);
        assert_eq!(approved_output("bash", Some("x")), None);
    }

    #[test]
    fn persisted_follow_up_reparks_approvals_and_refuses_declines() {
        assert_eq!(persisted_follow_up(true), PersistedFollowUp::RePark);
        assert_eq!(
            persisted_follow_up(false),
            PersistedFollowUp::Refuse(DECLINED_OUTPUT)
        );
    }

    fn find_step<'a>(
        case: &'a Value,
        action: &str,
    ) -> Result<&'a Value, Box<dyn std::error::Error>> {
        let steps = case["steps"].as_array().ok_or("steps is not an array")?;
        let step = steps
            .iter()
            .find(|step| step["action"] == action)
            .ok_or_else(|| format!("no {action} step"))?;
        Ok(step)
    }

    fn gated_ids(case: &Value) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        Ok(case["parkedRows"]
            .as_array()
            .ok_or("parkedRows is not an array")?
            .iter()
            .flat_map(|row| approval_calls(&row["snapshot"]))
            .map(|call| call.tool_call_id)
            .collect())
    }

    fn approval_call_id(case: &Value) -> Result<&str, Box<dyn std::error::Error>> {
        case["events"]
            .as_array()
            .ok_or("events is not an array")?
            .iter()
            .rev()
            .find(|event| event["type"] == "tool_approval_required")
            .and_then(|event| event["toolCallId"].as_str())
            .ok_or("no tool_approval_required event".into())
    }

    /// The last request's item for `tool_call_id` with the given `type`.
    fn last_request_item<'a>(
        case: &'a Value,
        kind: &str,
        tool_call_id: &str,
    ) -> Result<&'a Value, Box<dyn std::error::Error>> {
        let input = case["providerRequests"]
            .as_array()
            .ok_or("providerRequests is not an array")?
            .last()
            .and_then(|request| request["input"].as_array())
            .ok_or("last request has no input")?;
        input
            .iter()
            .find(|item| item["type"] == kind && item["call_id"] == tool_call_id)
            .ok_or_else(|| format!("no {kind} for the call").into())
    }

    fn call_name<'a>(
        case: &'a Value,
        tool_call_id: &str,
    ) -> Result<&'a str, Box<dyn std::error::Error>> {
        last_request_item(case, "function_call", tool_call_id)?["name"]
            .as_str()
            .ok_or("function_call has no name".into())
    }

    fn parsed_raw_output<'a>(
        case: &'a Value,
        tool_call_id: &str,
    ) -> Result<&'a str, Box<dyn std::error::Error>> {
        last_request_item(case, "function_call_output", tool_call_id)?["output"]
            .as_str()
            .ok_or("function_call_output has no string output".into())
    }

    fn parsed_output(
        case: &Value,
        tool_call_id: &str,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_str(parsed_raw_output(
            case,
            tool_call_id,
        )?)?)
    }

    fn self_suspended_snapshot(tool_call_id: &str) -> Value {
        json!({"context": {"ask": {
            "status": "suspended",
            "suspendPayload": {"toolName": "ask_user", "toolCallId": tool_call_id}
        }}})
    }

    #[test]
    fn no_stored_snapshot_means_the_run_is_not_suspended() {
        assert_eq!(stored_run(&[]), StoredRun::NotSuspended);
    }

    #[test]
    fn stored_snapshot_lists_the_ids_of_the_calls_it_suspends() {
        assert_eq!(
            stored_run(&[self_suspended_snapshot("call_1")]),
            StoredRun::Suspended {
                suspended_tool_call_ids: vec!["call_1".to_owned()],
            }
        );
    }

    #[test]
    fn request_access_schema_accepts_strings_and_string_lists_only() {
        assert_eq!(request_access_resume_error(&json!("yes")), None);
        assert_eq!(request_access_resume_error(&json!(["a", "b"])), None);
        for bad in [json!({"approved": true}), json!(["a", 1]), json!(null)] {
            assert!(request_access_resume_error(&bad).is_some(), "{bad}");
        }
    }

    #[test]
    fn generate_decline_reports_the_provided_arguments() {
        let data = resume_data("resumeGenerate", false, Some("oracle decline"));
        assert_eq!(
            request_access_resume_error(&data).as_deref(),
            Some(
                "Tool input validation failed for request_access. Please fix the following errors and try again:\n- root: Invalid input\n\nProvided arguments: {\n  \"approved\": false,\n  \"reason\": \"oracle decline\"\n}"
            )
        );
    }

    #[test]
    fn resume_data_matches_each_route() {
        assert_eq!(resume_data("resumeStream", true, None), json!("yes"));
        assert_eq!(resume_data("resumeStream", false, Some("x")), json!("n"));
        assert_eq!(request_access_resume_error(&resume_data("resumeStream", false, None)), None);
        assert_eq!(
            resume_data("resumeGenerate", true, Some("ignored")),
            json!({"approved": true})
        );
    }

    #[test]
    fn provided_arguments_cut_at_200_utf16_units() {
        assert_eq!(truncate_utf16(&"x".repeat(200), 200), "x".repeat(200));
        assert_eq!(
            truncate_utf16(&"x".repeat(201), 200),
            format!("{}... (truncated)", "x".repeat(200))
        );
        // Each astral character is two UTF-16 units, so 101 of them cut back to 100.
        assert_eq!(
            truncate_utf16(&"\u{1F600}".repeat(101), 200),
            format!("{}... (truncated)", "\u{1F600}".repeat(100))
        );
    }
}
