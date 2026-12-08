//! Reads a stored agentic-loop workflow snapshot the way Mastra's run registry does, to find the
//! suspended runs of a thread and the approval-gated tool calls each one is parked on.
//!
//! Mirrors `listSuspendedRuns` and `#getSuspendedToolCalls` in `@mastra/core`
//! (run-registry-CCh16a_c.js:94416 and :93046), plus the snapshot helpers
//! `getSnapshotMemoryInfo` (stream-DuYKlc4x.js:1785) and `#getSnapshotAgentId` (:93028).
//! The storage row is the caller's; every function here takes the parsed snapshot.

use serde_json::{Map, Value};

/// A tool call parked in a suspended run, as `#getSuspendedToolCalls` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuspendedToolCall {
    /// `None` when the payload carries no id and no resume label names its step.
    pub tool_call_id: Option<String>,
    pub tool_name: Option<String>,
    /// `true` for an approval-gated call; `false` for a tool that suspended itself (`ask_user`,
    /// `submit_plan`, ...).
    pub requires_approval: bool,
    /// The raw `args` the listing carries for an approval-gated call (`requireToolApproval.args`,
    /// or `args` of a `type: "approval"` payload); `None` when the payload has no such key.
    pub args: Option<Value>,
    /// The raw `toolCallSuspended` a self-suspended tool recorded; `None` for approval-gated calls
    /// and when the payload has no such key.
    pub suspend_payload: Option<Value>,
}

/// An approval-gated tool call parked in a suspended run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalCall {
    pub tool_call_id: String,
    pub tool_name: Option<String>,
}

/// Every tool call parked in a stored snapshot, in step order (`#getSuspendedToolCalls`).
///
/// A `requireToolApproval` payload, or a `type: "approval"` payload, is approval-gated. Any other
/// payload that names a tool, an id or a suspended tool call is a self-suspension. Foreach
/// iterations replace the step payload when any are suspended.
pub fn suspended_tool_calls(snapshot: &Value) -> Vec<SuspendedToolCall> {
    let mut calls = Vec::new();
    let Some(context) = snapshot.get("context").and_then(Value::as_object) else {
        return calls;
    };
    for (step_key, step) in js_ordered(context) {
        if step.get("status").and_then(Value::as_str) != Some("suspended") {
            continue;
        }
        let Some(payload) = step.get("suspendPayload").filter(|value| value.is_object()) else {
            continue;
        };
        let iterations = suspended_foreach_payloads(payload);
        if iterations.is_empty() {
            push_suspended_call(snapshot, step_key, payload, &mut calls);
        } else {
            for iteration in iterations {
                push_suspended_call(snapshot, step_key, iteration, &mut calls);
            }
        }
    }
    calls
}

/// The approval-gated calls of a stored snapshot that carry an id: the calls an approve or decline
/// can target.
pub fn approval_calls(snapshot: &Value) -> Vec<ApprovalCall> {
    suspended_tool_calls(snapshot)
        .into_iter()
        .filter_map(|call| match (call.requires_approval, call.tool_call_id) {
            (true, Some(tool_call_id)) => Some(ApprovalCall {
                tool_call_id,
                tool_name: call.tool_name,
            }),
            _ => None,
        })
        .collect()
}

/// The entries of a JSON object in JavaScript's own-property order: array-index keys ascending,
/// then the other keys in insertion order. Step keys are read in this order.
fn js_ordered(map: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut indexed: Vec<(u32, &String, &Value)> = Vec::new();
    let mut named: Vec<(&String, &Value)> = Vec::new();
    for (key, value) in map {
        match array_index(key) {
            Some(index) => indexed.push((index, key, value)),
            None => named.push((key, value)),
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    indexed
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(named)
        .collect()
}

/// An array index: a canonical decimal string below 2^32 - 1.
fn array_index(key: &str) -> Option<u32> {
    let canonical = key == "0"
        || (key.starts_with(|c: char| ('1'..='9').contains(&c))
            && key.bytes().all(|byte| byte.is_ascii_digit()));
    if !canonical {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index < u32::MAX)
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

fn push_suspended_call(
    snapshot: &Value,
    step_key: &str,
    payload: &Value,
    calls: &mut Vec<SuspendedToolCall>,
) {
    let str_field =
        |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    if let Some(call) = payload
        .get("requireToolApproval")
        .filter(|call| is_truthy(call))
    {
        calls.push(SuspendedToolCall {
            tool_call_id: str_field(call, "toolCallId"),
            tool_name: str_field(call, "toolName"),
            requires_approval: true,
            args: call.get("args").cloned(),
            suspend_payload: None,
        });
    } else if payload.get("type").and_then(Value::as_str) == Some("approval")
        && payload.get("toolCallId").is_some_and(is_truthy)
    {
        calls.push(SuspendedToolCall {
            tool_call_id: str_field(payload, "toolCallId"),
            tool_name: str_field(payload, "toolName"),
            requires_approval: true,
            args: payload.get("args").cloned(),
            suspend_payload: None,
        });
    } else if ["toolCallSuspended", "toolName", "toolCallId"]
        .iter()
        .any(|key| payload.get(*key).is_some_and(is_truthy))
    {
        calls.push(SuspendedToolCall {
            tool_call_id: str_field(payload, "toolCallId")
                .or_else(|| resume_label_for_step(snapshot, step_key)),
            tool_name: str_field(payload, "toolName"),
            requires_approval: false,
            args: None,
            suspend_payload: payload.get("toolCallSuspended").cloned(),
        });
    }
}

/// The one resume label that targets `step_key`; zero or several labels name none.
fn resume_label_for_step(snapshot: &Value, step_key: &str) -> Option<String> {
    let labels = snapshot.get("resumeLabels")?.as_object()?;
    let mut matching = labels
        .iter()
        .filter(|(_, target)| target.get("stepId").and_then(Value::as_str) == Some(step_key));
    match (matching.next(), matching.next()) {
        (Some((label, _)), None) => Some(label.clone()),
        _ => None,
    }
}

/// The controller agent a stored run belongs to: the first suspended step's `__agentId`, else the
/// workflow input's `agentId`.
pub fn agent_id(snapshot: &Value) -> Option<&str> {
    let context = snapshot.get("context")?;
    let suspended_marker = js_ordered(context.as_object()?).into_iter().find_map(|(_, step)| {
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
    let stream_state = js_ordered(context).into_iter().find_map(|(_, step)| {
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
    fn self_suspended_tools_are_listed_but_not_approvable() {
        let snapshot = json!({
            "context": {
                "ask": {"status": "suspended", "suspendPayload": {"toolCallId": "call_2", "toolName": "ask_user"}}
            }
        });
        assert_eq!(
            suspended_tool_calls(&snapshot),
            vec![SuspendedToolCall {
                tool_call_id: Some("call_2".to_owned()),
                tool_name: Some("ask_user".to_owned()),
                requires_approval: false,
                args: None,
                suspend_payload: None,
            }]
        );
    }

    #[test]
    fn listed_calls_carry_the_raw_args_and_suspend_payload_the_payload_holds() {
        let snapshot = json!({
            "context": {
                "gated": {"status": "suspended", "suspendPayload": {"requireToolApproval": {"toolCallId": "call_g", "toolName": "write_file", "args": {"path": "a", "n": null}}}},
                "typed": {"status": "suspended", "suspendPayload": {"type": "approval", "toolCallId": "call_t", "toolName": "rm", "args": null}},
                "asked": {"status": "suspended", "suspendPayload": {"toolName": "ask_user", "toolCallId": "call_a", "toolCallSuspended": {"question": "q"}}}
            }
        });
        let calls = suspended_tool_calls(&snapshot);
        assert_eq!(calls[0].args, Some(json!({"path": "a", "n": null})));
        assert_eq!(calls[0].suspend_payload, None);
        assert_eq!(calls[1].args, Some(Value::Null));
        assert_eq!(calls[2].args, None);
        assert_eq!(calls[2].suspend_payload, Some(json!({"question": "q"})));
    }

    #[test]
    fn self_suspended_call_without_an_id_takes_the_single_resume_label_of_its_step() {
        let snapshot = json!({
            "resumeLabels": {"label_a": {"stepId": "ask"}, "label_b": {"stepId": "other"}},
            "context": {
                "ask": {"status": "suspended", "suspendPayload": {"toolName": "submit_plan", "toolCallSuspended": {"path": "p"}}}
            }
        });
        assert_eq!(
            suspended_tool_calls(&snapshot),
            vec![SuspendedToolCall {
                tool_call_id: Some("label_a".to_owned()),
                tool_name: Some("submit_plan".to_owned()),
                requires_approval: false,
                args: None,
                suspend_payload: Some(json!({"path": "p"})),
            }]
        );
    }

    #[test]
    fn ambiguous_resume_labels_name_no_call() {
        let snapshot = json!({
            "resumeLabels": {"a": {"stepId": "ask"}, "b": {"stepId": "ask"}},
            "context": {
                "ask": {"status": "suspended", "suspendPayload": {"toolName": "ask_user"}}
            }
        });
        assert_eq!(suspended_tool_calls(&snapshot)[0].tool_call_id, None);
    }

    #[test]
    fn require_tool_approval_wins_over_the_self_suspend_shape() {
        let snapshot = parked(
            "oracle",
            json!({
                "toolName": "ask_user",
                "requireToolApproval": {"toolCallId": "call_9", "toolName": "write_file"}
            }),
        );
        assert_eq!(
            suspended_tool_calls(&snapshot),
            vec![SuspendedToolCall {
                tool_call_id: Some("call_9".to_owned()),
                tool_name: Some("write_file".to_owned()),
                requires_approval: true,
                args: None,
                suspend_payload: None,
            }]
        );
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
    fn approval_calls_follow_the_snapshot_step_insertion_order() {
        let snapshot: Value = serde_json::from_str(
            r#"{"context":{
                "zeta":{"status":"suspended","suspendPayload":{"requireToolApproval":{"toolCallId":"call_z"}}},
                "alpha":{"status":"suspended","suspendPayload":{"requireToolApproval":{"toolCallId":"call_a"}}}
            }}"#,
        )
        .expect("valid snapshot json");
        let ids: Vec<String> = approval_calls(&snapshot)
            .into_iter()
            .map(|call| call.tool_call_id)
            .collect();
        assert_eq!(ids, vec!["call_z".to_owned(), "call_a".to_owned()]);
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
