//! The session-side steps of a run start: the source session the run is
//! filed under, the request context, the memory resource, and the thread.

use serde_json::{Map, Value};

use super::js::{field, get, object, strict_eq, template, truthy};
use super::ports::{Failure, StartPorts, call_array};

/// `resolveSourceSession`: the caller's own session on this project.
pub fn resolve_source_session(ports: &dyn StartPorts, request: &Value) -> Result<Value, Failure> {
    let session = ports.call(
        "sourceControl.sessions.getBySessionId",
        get(request, "sessionId").clone(),
    )?;
    if !truthy(&session)
        || !strict_eq(session.get("orgId"), request.get("orgId"))
        || !strict_eq(session.get("userId"), request.get("userId"))
    {
        return Err(Failure::error("Factory session not found"));
    }
    let not_found = || Failure::error("Factory session repository not found");
    let bound = get(&session, "projectRepositoryId");
    if !truthy(bound) {
        return Err(not_found());
    }
    let link = ports.call(
        "sourceControl.projectRepositories.get",
        object(vec![
            ("orgId", field(request, "orgId")),
            ("id", Some(bound.clone())),
        ]),
    )?;
    if !truthy(&link) {
        return Err(not_found());
    }
    let connection = ports.call(
        "sourceControl.connections.get",
        object(vec![
            ("orgId", field(request, "orgId")),
            ("id", field(&link, "connectionId")),
        ]),
    )?;
    if !truthy(&connection)
        || !strict_eq(
            connection.get("factoryProjectId"),
            request.get("factoryProjectId"),
        )
    {
        return Err(Failure::error(
            "Factory session does not belong to this project",
        ));
    }
    Ok(session)
}

/// `request.requestContext ?? new RequestContext()`, with the `user` key
/// filled in when it holds no object.
pub fn request_context(request: &Value) -> Value {
    let mut entries = match get(request, "requestContext") {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    let has_user = matches!(
        entries.get("user"),
        Some(Value::Object(_) | Value::Array(_))
    );
    if !has_user {
        entries.insert(
            "user".to_string(),
            object(vec![
                ("workosId", field(request, "userId")),
                ("organizationId", field(request, "orgId")),
            ]),
        );
    }
    Value::Object(entries)
}

/// `runMemoryResource`: trusted runs share the Factory's resource; a run on
/// attacker-controllable content keeps its own and refuses a session that
/// already shares memory.
pub fn memory_resource(
    ports: &dyn StartPorts,
    request: &Value,
    source: &Value,
    untrusted: bool,
) -> Result<Option<Value>, Failure> {
    let session_id = source.get("sessionId");
    let existing = ports.call(
        "controller.queryThreadById",
        object(vec![("threadId", session_id.cloned())]),
    )?;
    let resource = existing.get("resourceId");
    if strict_eq(resource, session_id) {
        return Ok(session_id.cloned());
    }
    if !untrusted {
        return Ok(match resource {
            Some(resource) if !resource.is_null() => Some(resource.clone()),
            _ => request.get("factoryProjectId").cloned(),
        });
    }
    if truthy(&existing) {
        let message = format!(
            "Session {} already shares memory with this Factory, so it cannot run untrusted content. Start the run in a new session.",
            template(session_id)
        );
        let failure = Failure::named("UntrustedSharedSessionError", message);
        return Err(match session_id {
            Some(id) => failure.with("sessionId", id.clone()),
            None => failure,
        });
    }
    Ok(session_id.cloned())
}

/// `configureThread`: title and pin the thread, and record the session on it.
pub fn configure_thread(ports: &dyn StartPorts, request: &Value) -> Result<Option<Value>, Failure> {
    let thread_id = call_array(ports, "session.thread.requireId", Vec::new())?;
    ports.call(
        "session.thread.rename",
        object(vec![
            ("title", field(request, "threadTitle")),
            ("pin", Some(Value::Bool(false))),
        ]),
    )?;
    ports.call(
        "session.thread.setSetting",
        object(vec![
            ("key", Some(Value::String("factorySessionId".to_string()))),
            ("value", field(request, "sessionId")),
        ]),
    )?;
    Ok((!thread_id.is_null()).then_some(thread_id))
}
