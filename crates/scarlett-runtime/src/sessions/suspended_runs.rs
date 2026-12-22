use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalCall {
    pub tool_call_id: String,
    pub tool_name: Option<String>,
}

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
        if let Some(iterations) = suspended_foreach_payloads(payload) {
            for iteration in iterations {
                push_approval_call(iteration, &mut calls);
            }
        } else {
            push_approval_call(payload, &mut calls);
        }
    }
    calls
}

fn suspended_foreach_payloads(payload: &Value) -> Option<Vec<&Value>> {
    let output = payload
        .get("__workflow_meta")
        .and_then(|meta| meta.get("foreachOutput"))?;
    fn suspended_payload(entry: &Value) -> Option<&Value> {
        (entry.get("status").and_then(Value::as_str) == Some("suspended"))
            .then(|| entry.get("suspendPayload"))
            .flatten()
            .filter(|value| value.is_object())
    }
    Some(match output {
        Value::Array(items) => items.iter().filter_map(suspended_payload).collect(),
        Value::Object(map) => map.values().filter_map(suspended_payload).collect(),
        _ => return None,
    })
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

use scarlett_core::domain::js_text::js_truthy as is_truthy;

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
    fn foreach_object_payloads_are_used_and_stale_outer_calls_are_ignored() {
        let snapshot = json!({
            "context": {
                "loop": {
                    "status": "suspended",
                    "suspendPayload": {
                        "requireToolApproval": {"toolCallId": "stale-outer"},
                        "__workflow_meta": {"foreachOutput": {
                            "done": {"status": "success"},
                            "waiting": {"status": "suspended", "suspendPayload": {
                                "requireToolApproval": {"toolCallId": "current", "toolName": "approve"}
                            }}
                        }}
                    }
                }
            }
        });
        assert_eq!(
            approval_calls(&snapshot),
            vec![ApprovalCall {
                tool_call_id: "current".to_owned(),
                tool_name: Some("approve".to_owned()),
            }]
        );
    }

    #[test]
    fn completed_foreach_output_does_not_reuse_stale_outer_approval() {
        let snapshot = json!({
            "context": {
                "loop": {
                    "status": "suspended",
                    "suspendPayload": {
                        "requireToolApproval": {"toolCallId": "stale-outer"},
                        "__workflow_meta": {"foreachOutput": [{"status": "success"}]}
                    }
                }
            }
        });
        assert!(approval_calls(&snapshot).is_empty());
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
