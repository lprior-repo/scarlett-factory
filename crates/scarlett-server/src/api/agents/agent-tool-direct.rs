use axum::{body::to_bytes, extract::Request, http::{HeaderMap, StatusCode, request::Parts}, response::Response};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{AGENT_BODY_LIMIT, StoredScope, native_json};
use super::tool_catalog::{self, Tool};
use super::tool_direct_store::{Call, fingerprint};

pub(super) struct Input {
    pub data: Value,
    pub context: Option<Value>,
    pub id: Option<String>,
}

impl Input {
    pub fn fingerprint(&self, parts: &Parts, tool: &str) -> String {
        fingerprint(&json!([tool, self.data, self.context, parts.uri.query()]))
    }
}

pub(super) async fn parse(request: Request) -> Result<(Parts, Input), Response> {
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, AGENT_BODY_LIMIT).await.map_err(|_| {
        fail(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large", &parts.headers)
    })?;
    let mut object = super::tool_calls::parse_tool_body(&bytes, &parts.headers)?;
    let data = object.remove("data").ok_or_else(|| issue("data", "data is required", &parts.headers))?;
    let context = object.remove("requestContext");
    if let Some(value) = context.as_ref().filter(|value| !value.is_object()) {
        let message = format!("Invalid input: expected record, received {}", super::json_type_name(Some(value)));
        return Err(issue("requestContext", &message, &parts.headers));
    }
    let id = match object.remove("toolCallId") {
        None => None,
        Some(Value::String(id)) if tool_catalog::valid_id(&id) => Some(id),
        Some(_) => return Err(issue("toolCallId", "Expected a nonempty tool call ID", &parts.headers)),
    };
    Ok((parts, Input { data, context, id }))
}

fn issue(field: &str, message: &str, headers: &HeaderMap) -> Response {
    native_json(StatusCode::BAD_REQUEST, json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}), headers)
}

pub(super) fn fail(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message}), headers)
}

pub(super) fn catalog_failure(error: tool_catalog::Error, headers: &HeaderMap) -> Response {
    use tool_catalog::Error;
    let status = match error {
        Error::Upstream => StatusCode::BAD_GATEWAY,
        Error::Capacity => StatusCode::SERVICE_UNAVAILABLE,
        Error::Collision => StatusCode::CONFLICT,
        Error::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    fail(status, &error.to_string(), headers)
}

pub(super) async fn resolve(
    storage: &super::ProjectReads, scope: &StoredScope, parts: &Parts, agent_id: &str, id: &str,
) -> Result<Tool, Response> {
    let agent = super::agent_detail(storage, scope, agent_id, &Map::new()).await
        .map_err(|_| fail(StatusCode::INTERNAL_SERVER_ERROR, "Agent storage unavailable", &parts.headers))?
        .ok_or_else(|| fail(StatusCode::NOT_FOUND, &format!("Agent with id {agent_id} not found"), &parts.headers))?;
    let assigned = tool_catalog::assignment(&agent["tools"], id);
    let browser_runtime = super::browser::tool_name(id).is_some() &&
        (super::browser::runtime(&parts.extensions, agent_id).is_some()
            || (super::browser::enabled(&agent["browser"])
                && parts.extensions.get::<std::sync::Arc<super::browser::Runtime>>().is_some()));
    let missing = || fail(StatusCode::NOT_FOUND, "Tool not found", &parts.headers);
    if assigned.is_none() && !browser_runtime && !id.starts_with("mcp-") {
        return Err(missing());
    }
    let mut catalog = tool_catalog::load(&storage.pool, scope, parts, Some(id)).await
        .map_err(|error| catalog_failure(error, &parts.headers))?;
    let mut tool = catalog.remove(id).or_else(|| catalog.into_values().next()).ok_or_else(missing)?;
    let assigned_to_agent = match &tool.remote {
        Some(remote) if tool.definition["source"] == "stored" => assigned.is_some_and(|value| {
            tool_catalog::same_binding(&value["implementation"], remote)
        }),
        Some(remote) => assigned.is_some() || remote.is_assigned(&agent["mcpClients"]),
        None if super::browser::tool_name(id).is_some() => browser_runtime,
        None => assigned.is_some(),
    };
    if !assigned_to_agent {
        return Err(missing());
    }
    tool.approval |= crate::units::agent_generate::approval::needs_approval(&agent, id)
        || assigned.is_some_and(|value| value["requireApproval"] == true);
    Ok(tool)
}

fn approved_pending(call: &Call<'_>, tool: &str, headers: &HeaderMap) -> Response {
    native_json(StatusCode::ACCEPTED, json!({"status":"requires-approval", "runId":call.run_id(),
        "toolCallId":call.id,"toolName":tool}), headers)
}

pub(super) fn previous(snapshot: &Value, input: &str, headers: &HeaderMap) -> Option<Response> {
    if snapshot["input"] != input {
        return Some(fail(StatusCode::CONFLICT,"Tool call ID was already used for a different request",headers));
    }
    match snapshot["status"].as_str() {
        Some("approved" | "pending") => None,
        Some("declined") => Some(fail(StatusCode::FORBIDDEN,"Tool call was declined",headers)),
        Some("finished") => {
            let status = snapshot["httpStatus"].as_u64().and_then(|status| u16::try_from(status).ok())
                .and_then(|status| StatusCode::from_u16(status).ok()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            Some(native_json(status, snapshot["body"].clone(), headers))
        }
        _ => Some(fail(StatusCode::CONFLICT,"Tool execution is in progress or its outcome is unknown; it will not run again",headers)),
    }
}

pub(super) async fn admit(
    call: &Call<'_>, pool: &PgPool, tool: &Tool, input: &str, headers: &HeaderMap,
) -> Result<Option<uuid::Uuid>, Response> {
    let target = fingerprint(&tool.target());
    let unavailable = |_| fail(StatusCode::INTERNAL_SERVER_ERROR,"Tool call storage unavailable",headers);
    if call.register(pool, input, &target, tool.approval).await.map_err(unavailable)? {
        if !tool.approval { return Ok(None); }
        let name = tool.definition["id"].as_str().map_or("", |id| id);
        return Err(approved_pending(call, name, headers));
    }
    let snapshot = call.read(pool).await.map_err(unavailable)?.ok_or_else(|| {
        fail(StatusCode::INTERNAL_SERVER_ERROR,"Tool call storage unavailable",headers)
    })?;
    if let Some(response) = previous(&snapshot, input, headers) { return Err(response); }
    if snapshot["target"] != target {
        return Err(fail(StatusCode::CONFLICT,"Tool definition changed; use a new tool call ID",headers));
    }
    if snapshot["status"] == "pending" {
        let name = tool.definition["id"].as_str().map_or("", |id| id);
        return Err(approved_pending(call, name, headers));
    }
    let approval = snapshot["approvalId"].as_str().and_then(|id| uuid::Uuid::parse_str(id).ok())
        .ok_or_else(|| fail(StatusCode::INTERNAL_SERVER_ERROR, "Tool approval is invalid", headers))?;
    if call.advance(pool, "approved", json!({"status":"started"})).await.map_err(unavailable)? {
        return Ok(Some(approval));
    }
    Err(fail(StatusCode::CONFLICT,"Tool call state changed; retry with the same ID",headers))
}

pub(super) async fn finish(call: &Call<'_>, pool: &PgPool, response: Response, headers: &HeaderMap) -> Response {
    let status = response.status();
    let (status, body) = match to_bytes(response.into_body(), 8 * 1024 * 1024).await {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(body) => (status, body),
            Err(_) => (StatusCode::BAD_GATEWAY, json!({"error":"Tool returned an invalid result"})),
        },
        Err(_) => (StatusCode::BAD_GATEWAY, json!({"error":"Tool result exceeds its response limit"})),
    };
    match call.advance(pool, "started", json!({"status":"finished", "httpStatus":status.as_u16(),"body":body})).await {
        Ok(true) => native_json(status, body, headers),
        _ => fail(StatusCode::INTERNAL_SERVER_ERROR, "Could not persist tool result; it will not run again", headers),
    }
}
