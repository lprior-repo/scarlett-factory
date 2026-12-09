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

pub(super) fn thinking_level(level: &str) -> Option<&str> {
    matches!(level, "off" | "low" | "medium" | "high" | "xhigh" | "max").then_some(level)
}

pub(super) fn state_changed(level: &str, metadata: &Value) -> Value {
    let threshold = |key, default: u32| {
        metadata
            .get(key)
            .filter(|value| value.is_number())
            .cloned()
            .unwrap_or_else(|| Value::from(default))
    };
    json!({"type":"state_changed","state":{
        "projectPath":"",
        "projectName":"",
        "factoryOrgUnresolved":true,
        "skipGlobalInstructions":true,
        "configDir":".mastracode",
        "gitBranch":"",
        "observationThreshold":threshold("observationThreshold", 30_000),
        "reflectionThreshold":threshold("reflectionThreshold", 40_000),
        "cavemanObservations":false,
        "observeAttachments":"auto",
        "thinkingLevel":level,
        "yolo":true,
        "permissionRules":{"categories":{},"tools":{}},
        "smartEditing":true,
        "notifications":"off",
        "tasks":[],
        "sandboxAllowedPaths":[],
        "pluginSkillPaths":[],
        "pluginCommandPaths":[],
        "pluginInstructions":[],
        "activePlan":null,
        "observerModelSelection":"auto",
        "reflectorModelSelection":"auto"
    },"changedKeys":["thinkingLevel"]})
}

pub(super) async fn select(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let (model, thinking) = match parse(body) {
        Ok(selection) => selection,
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
    let (status, body) = match registry
        .select_model(storage, &session_id, model, thinking)
        .await
    {
        Ok(true) => (StatusCode::OK, json!({"ok":true})),
        Ok(false) => (StatusCode::NOT_FOUND, session_not_started(&session_id)),
        Err(CreateError::Denied) => (StatusCode::NOT_FOUND, json!({"error":"Session not found"})),
        Err(CreateError::Database(error)) => {
            tracing::error!(%error, "controller model selection storage failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"error switching controller model"}),
            )
        }
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":error.to_string()}),
        ),
    };
    native_json(status, body, headers)
}

fn parse(body: Option<&Value>) -> Result<(&str, Option<&str>), Vec<Value>> {
    let Some(Value::Object(body)) = body else {
        return Err(vec![
            json!({"field":"root","message":"Invalid input: expected object, received undefined"}),
        ]);
    };
    let mut issues = Vec::new();
    let input = body.get("modelId");
    let model = input.and_then(Value::as_str);
    if model.is_none() {
        let received = input.map_or("undefined", json_kind);
        issues.push(json!({"field":"modelId","message":format!("Invalid input: expected string, received {received}")}));
    }
    let level = body.get("thinkingLevel");
    let thinking = level.and_then(Value::as_str).and_then(thinking_level);
    if level.is_some() && thinking.is_none() {
        issues.push(json!({"field":"thinkingLevel","message":r#"Invalid option: expected one of "off"|"low"|"medium"|"high"|"xhigh"|"max""#}));
    }
    match model {
        Some(model) if issues.is_empty() => Ok((model, thinking)),
        _ => Err(issues),
    }
}
