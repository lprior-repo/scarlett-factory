//! Reads a stored agentic-loop workflow snapshot the way Mastra's run registry does, to find the
//! suspended runs of a thread and the approval-gated tool calls each one is parked on.
//!
//! Mirrors `listSuspendedRuns` and `#getSuspendedToolCalls` in `@mastra/core`
//! (run-registry-CCh16a_c.js:94416 and :93046), plus the snapshot helpers
//! `getSnapshotMemoryInfo` (stream-DuYKlc4x.js:1785) and `#getSnapshotAgentId` (:93028).
//! The storage row is the caller's; every function here takes the parsed snapshot.

use serde_json::Value;

/// An approval-gated tool call parked in a suspended run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalCall {
    pub tool_call_id: String,
    pub tool_name: Option<String>,
}

/// Approval-gated tool calls in one stored snapshot, in step order.
///
/// Each suspended step's payload contributes its `requireToolApproval` call, or a
/// `type: "approval"` payload's own call. Foreach iterations replace the step payload when any
/// are suspended. A call without a string id is dropped: an approval can only target a known id.
pub fn approval_calls(snapshot: &Value) -> Vec<ApprovalCall> {
    let mut calls = Vec::new();
    let Some(context) = snapshot.get("context").and_then(Value::as_object) else {
        return calls;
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
            push_approval_call(payload, &mut calls);
        } else {
            for iteration in iterations {
                push_approval_call(iteration, &mut calls);
            }
        }
    }
    calls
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

fn push_approval_call(payload: &Value, calls: &mut Vec<ApprovalCall>) {
    let (call, tool_name) = match payload.get("requireToolApproval") {
        Some(call) if is_truthy(call) => (
            call,
            call.get("toolName")
                .and_then(Value::as_str)
                .map(str::to_owned),
        ),
        _ if payload.get("type").and_then(Value::as_str) == Some("approval") => (
            payload,
            payload
                .get("toolName")
                .and_then(Value::as_str)
                .map(str::to_owned),
        ),
        _ => return,
    };
    if let Some(id) = call.get("toolCallId").and_then(Value::as_str) {
        calls.push(ApprovalCall {
            tool_call_id: id.to_owned(),
            tool_name,
        });
    }
}

/// The controller agent a stored run belongs to: the first suspended step's `__agentId`, else the
/// workflow input's `agentId`.
pub fn agent_id(snapshot: &Value) -> Option<&str> {
    let context = snapshot.get("context")?;
    let suspended_marker = context.as_object()?.values().find_map(|step| {
        if step.get("status").and_then(Value::as_str) != Some("suspended") {
            return None;
        }
        step.get("suspendPayload")
            .and_then(|payload| payload.get("__agentId"))
            .filter(|id| is_truthy(id))
    });
    match suspended_marker {
        Some(id) => id.as_str(),
        None => context
            .get("input")
            .and_then(|input| input.get("agentId"))
            .and_then(Value::as_str),
    }
}

/// The memory info a stored run was started with: the first suspended step's stream state's
/// message-list memory info, else the workflow input's. A suspended stream state with no memory
/// info yields none, without falling back to the input.
pub fn memory_info(snapshot: &Value) -> Option<&Value> {
    let context = snapshot.get("context")?.as_object()?;
    let stream_state = context.values().find_map(|step| {
        if step.get("status").and_then(Value::as_str) != Some("suspended") {
            return None;
        }
        step.get("suspendPayload")
            .and_then(|payload| payload.get("__streamState"))
            .filter(|state| is_truthy(state))
    });
    match stream_state {
        Some(state) => state
            .get("messageList")
            .and_then(|list| list.get("memoryInfo"))
            .filter(|info| !info.is_null()),
        None => context
            .get("input")
            .and_then(|input| input.get("messageListState"))
            .and_then(|state| state.get("memoryInfo"))
            .filter(|info| info.is_object()),
    }
}

/// Whether a stored suspended run is one the listing returns for this thread, resource and agent.
///
/// `row_resource_id` is the workflow row's own `resourceId`; the run's resource is that, falling
/// back to the memory info's (`run.resourceId ?? memoryInfo?.resourceId`). An absent `thread_id`
/// or `resource_id` filter matches every run.
pub fn belongs_to_thread(
    snapshot: &Value,
    row_resource_id: Option<&str>,
    agent: &str,
    thread_id: Option<&str>,
    resource_id: Option<&str>,
) -> bool {
    if snapshot.get("status").and_then(Value::as_str) != Some("suspended") {
        return false;
    }
    if agent_id(snapshot) != Some(agent) {
        return false;
    }
    let info = memory_info(snapshot);
    let run_thread = info
        .and_then(|info| info.get("threadId"))
        .and_then(Value::as_str);
    let run_resource = row_resource_id.or_else(|| {
        info.and_then(|info| info.get("resourceId"))
            .and_then(Value::as_str)
    });
    let thread_matches = thread_id
        .filter(|id| !id.is_empty())
        .is_none_or(|wanted| run_thread == Some(wanted));
    let resource_matches = resource_id
        .filter(|id| !id.is_empty())
        .is_none_or(|wanted| run_resource == Some(wanted));
    thread_matches && resource_matches
}

/// JavaScript truthiness for a JSON value.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parked(agent: &str, payload: Value) -> Value {
        json!({
            "status": "suspended",
            "context": {
                "input": {"agentId": agent, "messageListState": {"memoryInfo": {"threadId": "t1", "resourceId": "r1"}}},
                "executionWorkflow": {"status": "suspended", "suspendPayload": payload}
            }
        })
    }

    #[test]
    fn approval_calls_read_the_gated_call_with_its_tool_name() {
        let snapshot = parked(
            "oracle",
            json!({
                "__agentId": "oracle",
                "requireToolApproval": {"toolCallId": "call_6d", "toolName": "submit_plan", "args": {}}
            }),
        );
        assert_eq!(
            approval_calls(&snapshot),
            vec![ApprovalCall {
                tool_call_id: "call_6d".to_owned(),
                tool_name: Some("submit_plan".to_owned()),
            }]
        );
    }

    #[test]
    fn approval_calls_skip_steps_that_are_not_suspended_and_plain_suspensions() {
        let snapshot = json!({
            "context": {
                "done": {"status": "success", "suspendPayload": {"requireToolApproval": {"toolCallId": "call_1"}}},
                "ask": {"status": "suspended", "suspendPayload": {"toolCallId": "call_2", "toolName": "ask_user"}}
            }
        });
        assert!(approval_calls(&snapshot).is_empty());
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
        let ids: Vec<String> = approval_calls(&snapshot)
            .into_iter()
            .map(|call| call.tool_call_id)
            .collect();
        assert_eq!(ids, vec!["item_1".to_owned(), "item_2".to_owned()]);
    }

    #[test]
    fn calls_without_an_id_are_not_approvable() {
        let snapshot = json!({
            "context": {"step": {"status": "suspended", "suspendPayload": {"requireToolApproval": {"toolName": "x"}}}}
        });
        assert!(approval_calls(&snapshot).is_empty());
    }

    #[test]
    fn agent_comes_from_the_suspended_step_before_the_input() {
        let snapshot = parked("oracle", json!({"__agentId": "stepper"}));
        assert_eq!(agent_id(&snapshot), Some("stepper"));
        let unmarked = parked("oracle", json!({"toolCallId": "x"}));
        assert_eq!(agent_id(&unmarked), Some("oracle"));
    }

    #[test]
    fn memory_info_from_a_stream_state_does_not_fall_back_to_the_input() {
        let snapshot = json!({
            "context": {
                "input": {"messageListState": {"memoryInfo": {"threadId": "t1"}}},
                "step": {"status": "suspended", "suspendPayload": {"__streamState": {"messageList": {}}}}
            }
        });
        assert_eq!(memory_info(&snapshot), None);
    }

    #[test]
    fn runs_match_by_agent_thread_and_resource_like_the_listing() {
        let snapshot = parked("oracle", json!({}));
        assert!(belongs_to_thread(
            &snapshot,
            None,
            "oracle",
            Some("t1"),
            Some("r1")
        ));
        assert!(belongs_to_thread(
            &snapshot,
            Some("r1"),
            "oracle",
            None,
            None
        ));
        assert!(belongs_to_thread(
            &snapshot,
            None,
            "oracle",
            Some(""),
            Some("")
        ));
        assert!(!belongs_to_thread(
            &snapshot,
            None,
            "other",
            Some("t1"),
            None
        ));
        assert!(!belongs_to_thread(
            &snapshot,
            None,
            "oracle",
            Some("t2"),
            None
        ));
        assert!(!belongs_to_thread(
            &snapshot,
            None,
            "oracle",
            None,
            Some("r2")
        ));
        assert!(!belongs_to_thread(
            &snapshot,
            Some("r9"),
            "oracle",
            None,
            Some("r1")
        ));
    }

    #[test]
    fn only_suspended_snapshots_are_listed() {
        let mut snapshot = parked("oracle", json!({}));
        snapshot["status"] = json!("success");
        assert!(!belongs_to_thread(&snapshot, None, "oracle", None, None));
    }
}
