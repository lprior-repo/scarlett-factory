//! The session-side steps of a run start: the source session the run is
//! filed under, the request context, the memory resource, and the thread.

use serde_json::{Map, Value};

use super::js::{field, get, object, str_of, truthy};
use super::ports::{Failure, StartPorts, call_array};

/// `resolveSourceSession`: the caller's own session on this project.
pub fn resolve_source_session(ports: &dyn StartPorts, request: &Value) -> Result<Value, Failure> {
    let session = ports.call(
        "sourceControl.sessions.getBySessionId",
        get(request, "sessionId").clone(),
    )?;
    if !truthy(&session)
        || get(&session, "orgId") != get(request, "orgId")
        || get(&session, "userId") != get(request, "userId")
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
        || get(&connection, "factoryProjectId") != get(request, "factoryProjectId")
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
) -> Result<Value, Failure> {
    let session_id = get(source, "sessionId");
    let existing = ports.call(
        "controller.queryThreadById",
        object(vec![("threadId", Some(session_id.clone()))]),
    )?;
    if get(&existing, "resourceId") == session_id && truthy(session_id) {
        return Ok(session_id.clone());
    }
    if !untrusted {
        let resource = get(&existing, "resourceId");
        return Ok(if resource.is_null() {
            get(request, "factoryProjectId").clone()
        } else {
            resource.clone()
        });
    }
    if truthy(&existing) {
        let message = format!(
            "Session {} already shares memory with this Factory, so it cannot run untrusted content. Start the run in a new session.",
            str_of(session_id)
        );
        return Err(Failure::named("UntrustedSharedSessionError", message)
            .with("sessionId", session_id.clone()));
    }
    Ok(session_id.clone())
}

/// `configureThread`: title and pin the thread, and record the session on it.
pub fn configure_thread(ports: &dyn StartPorts, request: &Value) -> Result<String, Failure> {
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
    Ok(str_of(&thread_id).to_string())
}
