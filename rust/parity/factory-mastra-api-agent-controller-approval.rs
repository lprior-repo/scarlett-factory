use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{
    ProjectReads, Registry, controller_not_found, json_kind, lifecycle::CreateError, native_json,
    session_not_started,
};
use crate::units::hono_decode_component;
use factory_turn::approval_park::{ApprovalHub, Response as ApprovalResponse};

#[derive(Clone)]
struct Parsed {
    tool_call_id: String,
    approved: bool,
    always_allow: bool,
    run_id: Option<String>,
    resume_data: Value,
}

fn root_issue() -> Value {
    json!({"field":"root","message":"Invalid input: expected object, received undefined"})
}

fn parse_approval(body: Option<&Value>) -> Result<Parsed, Vec<Value>> {
    let Some(Value::Object(body)) = body else {
        return Err(vec![root_issue()]);
    };
    let mut issues = Vec::new();
    let tool_call_id = body.get("toolCallId");
    if !tool_call_id.is_some_and(Value::is_string) {
        let received = tool_call_id.map_or("undefined", json_kind);
        issues.push(json!({"field":"toolCallId","message":format!("Invalid input: expected string, received {received}")}));
    }
    let approved = body.get("approved");
    if !approved.is_some_and(Value::is_boolean) {
        let received = approved.map_or("undefined", json_kind);
        issues.push(json!({"field":"approved","message":format!("Invalid input: expected boolean, received {received}")}));
    }
    let always_allow = body.get("alwaysAllowCategory");
    if always_allow.is_some_and(|value| !value.is_boolean()) {
        let received = always_allow.map_or("undefined", json_kind);
        issues.push(json!({"field":"alwaysAllowCategory","message":format!("Invalid input: expected boolean, received {received}")}));
    }
    let request_context = body.get("requestContext");
    if request_context.is_some_and(|value| !value.is_object()) {
        let received = request_context.map_or("undefined", json_kind);
        issues.push(json!({"field":"requestContext","message":format!("Invalid input: expected record, received {received}")}));
    }
    if issues.is_empty()
        && always_allow.and_then(Value::as_bool) == Some(true)
        && approved.and_then(Value::as_bool) == Some(false)
    {
        issues.push(json!({"field":"alwaysAllowCategory","message":"alwaysAllowCategory requires approved: true"}));
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    Ok(Parsed {
        tool_call_id: tool_call_id
            .and_then(Value::as_str)
            .map_or_else(String::new, str::to_owned),
        approved: approved.and_then(Value::as_bool).unwrap_or(false),
        always_allow: always_allow.and_then(Value::as_bool).unwrap_or(false),
        run_id: None,
        resume_data: Value::Null,
    })
}

fn parse_suspension(body: Option<&Value>) -> Result<Parsed, Vec<Value>> {
    let Some(Value::Object(body)) = body else {
        return Err(vec![root_issue()]);
    };
    let mut issues = Vec::new();
    let tool_call_id = body.get("toolCallId");
    match tool_call_id {
        Some(value) if value.is_string() => {
            if value.as_str().is_some_and(str::is_empty) {
                issues.push(json!({"field":"toolCallId","message":"Too small: expected string to have >=1 characters"}));
            }
        }
        Some(value) => {
            let received = json_kind(value);
            issues.push(json!({"field":"toolCallId","message":format!("Invalid input: expected string, received {received}")}));
        }
        None => issues.push(json!({"field":"toolCallId","message":"Invalid input: expected string, received undefined"})),
    }
    let run_id = body.get("runId");
    if run_id.is_some_and(|value| !value.is_string()) {
        let received = run_id.map_or("undefined", json_kind);
        issues.push(json!({"field":"runId","message":format!("Invalid input: expected string, received {received}")}));
    } else if run_id.is_some_and(|value| value.as_str().is_some_and(str::is_empty)) {
        issues.push(
            json!({"field":"runId","message":"Too small: expected string to have >=1 characters"}),
        );
    }
    let resume_data = body.get("resumeData");
    if resume_data.is_none() {
        issues.push(json!({"field":"resumeData","message":"Invalid input: expected nonoptional, received undefined"}));
    }
    let request_context = body.get("requestContext");
    if request_context.is_some_and(|value| !value.is_object()) {
        let received = request_context.map_or("undefined", json_kind);
        issues.push(json!({"field":"requestContext","message":format!("Invalid input: expected record, received {received}")}));
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    Ok(Parsed {
        tool_call_id: tool_call_id
            .and_then(Value::as_str)
            .map_or_else(String::new, str::to_owned),
        approved: false,
        always_allow: false,
        run_id: run_id.and_then(Value::as_str).map(str::to_owned),
        resume_data: resume_data.cloned().unwrap_or(Value::Null),
    })
}

pub(super) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    route: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let parsed = match route {
        "tool-approval" => parse_approval(body),
        _ => parse_suspension(body),
    };
    let parsed = match parsed {
        Ok(parsed) => parsed,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":issues}),
                headers,
            );
        }
    };
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let hub = match registry.session_hub(storage, &session_id).await {
        Ok(Some(hub)) => hub,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(CreateError::Denied) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(CreateError::Database(error)) => {
            tracing::error!(%error, "controller approval storage failed");
            let message = if route == "tool-approval" {
                "error responding to controller tool approval"
            } else {
                "error responding to controller tool suspension"
            };
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":message}),
                headers,
            );
        }
        Err(error) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.to_string()}),
                headers,
            );
        }
    };
    let (status, body) = if route == "tool-approval" {
        approval_response(&hub, &parsed)
    } else {
        suspension_response(&hub, &parsed)
    };
    native_json(status, body, headers)
}

fn approval_response(hub: &ApprovalHub, parsed: &Parsed) -> (StatusCode, Value) {
    let decision = if !parsed.approved {
        "decline"
    } else if parsed.always_allow {
        "always_allow_category"
    } else {
        "approve"
    };
    let armed = match hub
        .with_state(|state| state.is_armed(Some(parsed.tool_call_id.as_str()), None, None))
    {
        Ok(armed) => armed,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.to_string()}),
            );
        }
    };
    if armed {
        let response = ApprovalResponse {
            decision: Some(decision),
            call: Some(parsed.tool_call_id.as_str()),
            thread: None,
            run: None,
            decline_reason: None,
        };
        match hub.respond_to_approval(response) {
            Ok(result) => {
                if result.get("accepted").and_then(Value::as_bool) != Some(true) {
                    let reason = result.get("reason").cloned().unwrap_or(Value::Null);
                    (StatusCode::OK, json!({"ok":false,"reason":reason}))
                } else {
                    (StatusCode::OK, json!({"ok":true}))
                }
            }
            Err(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.to_string()}),
            ),
        }
    } else {
        (StatusCode::OK, json!({"ok":false,"reason":"not_pending"}))
    }
}

fn suspension_response(hub: &ApprovalHub, parsed: &Parsed) -> (StatusCode, Value) {
    let run_id = parsed.run_id.as_deref();
    let claim = match hub
        .with_state(|state| state.claim_suspension(Some(parsed.tool_call_id.as_str()), run_id))
    {
        Ok(claim) => claim,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.to_string()}),
            );
        }
    };
    if claim.get("accepted").and_then(Value::as_bool) != Some(true) {
        let reason = claim.get("reason").cloned().unwrap_or(Value::Null);
        return (StatusCode::OK, json!({"ok":false,"reason":reason}));
    }
    match hub.respond_to_suspension(
        parsed.resume_data.clone(),
        Some(parsed.tool_call_id.as_str()),
        run_id,
    ) {
        Ok(_) => (StatusCode::OK, json!({"ok":true})),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":error.to_string()}),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIN: &[u8] = include_bytes!("factory-controller-approval-original.json");

    fn recorded(name: &str) -> (StatusCode, Value) {
        let pin: Value = serde_json::from_slice(PIN).expect("pin parses");
        let request = pin["requests"]
            .as_array()
            .expect("requests")
            .iter()
            .find(|request| request["name"] == name)
            .expect("recorded request");
        let status = u16::try_from(request["status"].as_u64().expect("status"))
            .expect("status fits")
            .try_into()
            .expect("status is valid");
        (status, request["response"].clone())
    }

    fn parked_hub() -> ApprovalHub {
        let hub = ApprovalHub::default();
        hub.with_state(|state| {
            state.arm(
                "call_parked",
                "create-workflow",
                "session",
                "run",
                &json!({"request":"oracle:"}),
            );
            state.register_suspension("call_suspended", "session", "run");
        })
        .expect("hub parks");
        hub
    }

    #[test]
    fn pending_decisions_match_the_recorded_original() {
        let hub = parked_hub();
        let approve = Parsed {
            tool_call_id: "call_parked".to_owned(),
            approved: true,
            always_allow: false,
            run_id: None,
            resume_data: Value::Null,
        };
        let stale = Parsed {
            tool_call_id: "call_unknown".to_owned(),
            ..approve.clone()
        };
        assert_eq!(
            approval_response(&hub, &stale),
            recorded("toolApprovalUnknown")
        );
        assert_eq!(
            approval_response(&hub, &approve),
            recorded("toolApprovalApprove")
        );
        let resume = Parsed {
            tool_call_id: "call_suspended".to_owned(),
            approved: false,
            always_allow: false,
            run_id: Some("run".to_owned()),
            resume_data: json!("yes"),
        };
        let unknown = Parsed {
            tool_call_id: "call_unknown".to_owned(),
            resume_data: json!({}),
            run_id: None,
            ..resume.clone()
        };
        assert_eq!(
            suspension_response(&hub, &unknown),
            (
                StatusCode::OK,
                json!({"ok":false,"reason":"no_pending_suspension"})
            )
        );
        assert_eq!(
            suspension_response(&hub, &resume),
            recorded("toolSuspensionResume")
        );
        assert_eq!(
            suspension_response(&hub, &unknown),
            recorded("toolSuspensionUnknown")
        );
        let empty = ApprovalHub::default();
        assert_eq!(
            approval_response(&empty, &approve),
            recorded("notPendingToolApproval")
        );
        assert_eq!(
            suspension_response(&empty, &unknown),
            recorded("notPendingToolSuspension")
        );
    }
}
