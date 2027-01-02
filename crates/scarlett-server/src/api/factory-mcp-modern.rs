use super::events::{self, Subscription};
use super::protocol::{Context, RpcError, rpc_error};
use super::registry::VERSION;
use super::{HeaderMap, Response, StatusCode, Value, json, native_json, resources, tasks};
use base64::{
    Engine as _,
    prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD},
};
use futures_util::StreamExt;
use serde_json::Map;

pub(super) const REVISION: &str = "2026-07-28";
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const TASKS_EXTENSION: &str = "io.modelcontextprotocol/tasks";
const EVENTS_EXTENSION: &str = "io.modelcontextprotocol/events";

type Params = Map<String, Value>;

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    match headers.get(name) {
        Some(value) => match value.to_str() {
            Ok(text) => Some(text),
            Err(_) => None,
        },
        None => None,
    }
}

fn modern_header(headers: &HeaderMap) -> Option<&str> {
    text(headers, "mcp-protocol-version").filter(|version| {
        version.len() == REVISION.len() && version.starts_with("20") && *version >= REVISION
    })
}

fn field<'a>(message: &'a Value, key: &str) -> Option<&'a Value> {
    message.get("params")?.get(key)
}

fn claim(message: &Value) -> Option<&Value> {
    field(message, "_meta")?.get(VERSION_KEY)
}

pub(super) fn batch_is_modern(headers: &HeaderMap, items: &[Value]) -> bool {
    modern_header(headers).is_some() || items.iter().any(|item| claim(item).is_some())
}

pub(super) fn batch_rejection(headers: &HeaderMap) -> Response {
    let error = RpcError::new(
        -32600,
        format!(
            "Bad Request: JSON-RPC batches may not contain requests for protocol revision {REVISION} or later"
        ),
    );
    native_json(
        StatusCode::BAD_REQUEST,
        rpc_error(Value::Null, error),
        headers,
    )
}

fn mismatch(message: impl Into<String>) -> RpcError {
    RpcError::new(-32020, message)
}

fn unsupported(claimed: &str) -> RpcError {
    RpcError::new(-32022, format!("Unsupported protocol version: {claimed}"))
        .data(json!({"supported":[REVISION],"requested":claimed}))
}

fn envelope_problem(key: &str, problem: &str) -> RpcError {
    RpcError::new(
        -32602,
        format!("Invalid _meta envelope for protocol revision {REVISION}: {key}: {problem}"),
    )
    .data(json!({"envelope":{"key":key,"problem":problem}}))
}

fn name_source<'a>(method: &str, params: &'a Value) -> Option<&'a str> {
    let key = match method {
        "tools/call" => "name",
        "resources/read" => "uri",
        "tasks/get" | "tasks/update" | "tasks/cancel" => "taskId",
        _ => return None,
    };
    params.get(key)?.as_str()
}

fn decoded(value: &str) -> Option<String> {
    let encoded = value
        .strip_prefix("=?base64?")
        .and_then(|rest| rest.strip_suffix("?="));
    match encoded {
        Some(encoded) => {
            let bytes = match BASE64_STANDARD.decode(encoded) {
                Ok(bytes) => bytes,
                Err(_) => return None,
            };
            match String::from_utf8(bytes) {
                Ok(text) => Some(text),
                Err(_) => None,
            }
        }
        None => Some(value.to_owned()),
    }
}

fn classify(headers: &HeaderMap, message: &Value) -> Result<bool, RpcError> {
    let method = match message.get("method").and_then(Value::as_str) {
        Some(method) => method,
        None => "",
    };
    let claimed = claim(message);
    let header = text(headers, "mcp-protocol-version");
    if method == "initialize" && claimed.is_none() {
        return classify_initialize(headers, message);
    }
    let Some(claimed) = claimed else {
        return classify_missing_claim(headers, message);
    };
    classify_claimed(headers, message, method, claimed, header)
}

fn classify_initialize(headers: &HeaderMap, message: &Value) -> Result<bool, RpcError> {
    if let Some(version) = modern_header(headers) {
        return Err(mismatch(format!(
            "MCP-Protocol-Version header names {version}, which does not support initialize"
        )));
    }
    if let Some(version) = field(message, "protocolVersion")
        .and_then(Value::as_str)
        .filter(|version| *version >= REVISION)
    {
        return Err(unsupported(version));
    }
    Ok(false)
}

fn classify_missing_claim(headers: &HeaderMap, message: &Value) -> Result<bool, RpcError> {
    let Some(version) = modern_header(headers) else {
        return Ok(false);
    };
    let missing = match field(message, "_meta").and_then(Value::as_object) {
        None => vec!["_meta"],
        Some(meta) => [VERSION_KEY, CAPABILITIES_KEY]
            .into_iter()
            .filter(|key| !meta.contains_key(*key))
            .collect(),
    };
    Err(RpcError::new(
        -32602,
        format!(
            "Invalid params: the MCP-Protocol-Version header names protocol revision {version}, but the request is missing the required per-request envelope key(s): {}",
            missing.join(", ")
        ),
    )
    .data(json!({"envelope":{"missing":missing}})))
}

fn classify_claimed(
    headers: &HeaderMap,
    message: &Value,
    method: &str,
    claimed: &Value,
    header: Option<&str>,
) -> Result<bool, RpcError> {
    let claimed = claimed
        .as_str()
        .ok_or_else(|| envelope_problem(VERSION_KEY, "must be a string"))?;
    if !field(message, "_meta")
        .and_then(|meta| meta.get(CAPABILITIES_KEY))
        .is_some_and(Value::is_object)
    {
        return Err(envelope_problem(CAPABILITIES_KEY, "must be an object"));
    }
    if let Some(version) = header
        && version != claimed
    {
        return Err(mismatch(format!(
            "MCP-Protocol-Version header '{version}' does not match the request's '{claimed}'"
        )));
    }
    let method_header = text(headers, "mcp-method");
    if let Some(named) = method_header
        && named != method
    {
        return Err(mismatch(format!(
            "Mcp-Method header '{named}' does not match the request's '{method}'"
        )));
    }
    if claimed != REVISION {
        return Err(unsupported(claimed));
    }
    if header.is_none() {
        return Err(mismatch("Missing required MCP-Protocol-Version header"));
    }
    if method_header.is_none() {
        return Err(mismatch("Missing required Mcp-Method header"));
    }
    if let Some(params) = message.get("params")
        && let Some(name) = name_source(method, params)
    {
        let Some(named) = text(headers, "mcp-name") else {
            return Err(mismatch("Missing required Mcp-Name header"));
        };
        if decoded(named).as_deref() != Some(name) {
            return Err(mismatch(format!(
                "Mcp-Name header does not match the request's '{name}'"
            )));
        }
    }
    Ok(true)
}

pub(super) async fn respond(
    headers: &HeaderMap,
    message: &Value,
    context: &Context<'_>,
) -> Option<Response> {
    let id = message.get("id")?;
    let jsonrpc = message.get("jsonrpc").and_then(Value::as_str);
    if jsonrpc != Some("2.0") || !(id.is_string() || id.is_number()) {
        return None;
    }
    let method = message.get("method").and_then(Value::as_str)?;
    match classify(headers, message) {
        Ok(false) => return None,
        Ok(true) => {}
        Err(error) => {
            return Some(native_json(
                StatusCode::BAD_REQUEST,
                rpc_error(id.clone(), error),
                headers,
            ));
        }
    }
    let params = message.get("params")?.as_object()?;
    if method == "events/stream" {
        return Some(match stream(id, params, context).await {
            Ok(frames) => events::sse(headers, frames),
            Err(error) => reply(headers, id, Err(error)),
        });
    }
    Some(reply(headers, id, dispatch(method, params, context).await))
}

fn reply(headers: &HeaderMap, id: &Value, result: Result<Value, RpcError>) -> Response {
    match result {
        Ok(result) => native_json(
            StatusCode::OK,
            json!({"jsonrpc":"2.0","id":id,"result":result}),
            headers,
        ),
        Err(error) => {
            let status = if error.code == -32601 {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::OK
            };
            native_json(status, rpc_error(id.clone(), error), headers)
        }
    }
}

fn capabilities(context: &Context<'_>) -> Value {
    let mut extensions = json!({(EVENTS_EXTENSION):{}});
    if context.catalogue.offers(tasks::SURFACE)
        && let Some(map) = extensions.as_object_mut()
    {
        map.insert(TASKS_EXTENSION.to_owned(), json!({}));
    }
    json!({
        "tools":{"listChanged":false},
        "resources":{"listChanged":false,"subscribe":false},
        "extensions":extensions
    })
}

async fn dispatch(method: &str, params: &Params, context: &Context<'_>) -> Result<Value, RpcError> {
    let (result, cacheable) = match method {
        "server/discover" => (
            json!({"supportedVersions":[REVISION],"capabilities":capabilities(context)}),
            true,
        ),
        "tools/list" => (context.catalogue.tools(), true),
        "tools/call" => (call(params, context).await?, false),
        "resources/list" => (resources::rpc_list(context).await?, true),
        "resources/read" => (resources::rpc_read(context, Some(params)).await?, true),
        "events/list" => (list_events(params)?, false),
        "events/poll" => (poll(params, context).await?, false),
        "tasks/get" | "tasks/update" | "tasks/cancel"
            if context.catalogue.offers(tasks::SURFACE) =>
        {
            (task(method, params, context).await?, false)
        }
        _ => return Err(RpcError::new(-32601, "Method not found")),
    };
    Ok(finish_result(result, cacheable))
}

fn finish_result(mut result: Value, cacheable: bool) -> Value {
    let Some(map) = result.as_object_mut() else {
        return result;
    };
    if !map.contains_key("resultType") {
        map.insert("resultType".to_owned(), json!("complete"));
    }
    if cacheable {
        map.insert("ttlMs".to_owned(), json!(0));
        map.insert("cacheScope".to_owned(), json!("private"));
    }
    map.insert(
        "_meta".to_owned(),
        json!({
            "io.modelcontextprotocol/serverInfo":{"name":"Scarlett","version":VERSION}
        }),
    );
    result
}

async fn call(params: &Params, context: &Context<'_>) -> Result<Value, RpcError> {
    let wants_task = params
        .get("_meta")
        .and_then(|meta| meta.get(CAPABILITIES_KEY))
        .and_then(|capabilities| capabilities.get("extensions"))
        .and_then(|extensions| extensions.get(TASKS_EXTENSION))
        .is_some_and(Value::is_object);
    let scope = context.optional_scope().await?;
    if wants_task
        && let Some(scope) = &scope
        && let Some(start) = context.catalogue.workflow_start(params)?
    {
        let tasks = context.tasks(scope);
        return match tasks.create(start, context.server.principal()).await {
            Ok(Ok(task)) => Ok(task),
            Ok(Err(refused)) => {
                Ok(json!({"isError":true,"content":[{"type":"text","text":refused}]}))
            }
            Err(error) => Err(error.rpc()),
        };
    }
    Ok(context.catalogue.call(Some(params)).await?)
}

async fn task(method: &str, params: &Params, context: &Context<'_>) -> Result<Value, RpcError> {
    let task_id = params
        .get("taskId")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| RpcError::new(-32602, "Invalid params"))?;
    let scope = context.scope().await?;
    let tasks = context.tasks(&scope);
    let principal = context.server.principal();
    if method == "tasks/get" {
        return tasks
            .get(task_id, principal)
            .await
            .map_err(|error| error.rpc());
    }
    let responses = params.get("inputResponses");
    if responses.is_some_and(|given| !given.is_object()) {
        return Err(RpcError::new(-32602, "Invalid params"));
    }
    let key = tasks
        .owned(task_id, principal)
        .await
        .map_err(|error| error.rpc())?;
    let empty = json!({});
    let responses = match responses {
        Some(responses) => responses,
        None => &empty,
    };
    if method == "tasks/cancel" {
        tasks.cancel(&key).await
    } else {
        tasks.answer(&key, responses).await
    }
    .map_err(|error| error.rpc())?;
    Ok(json!({}))
}

fn decode_event_offset(cursor: &Value) -> Option<usize> {
    let bytes = match cursor.as_str() {
        Some(cursor) => match BASE64_URL_SAFE_NO_PAD.decode(cursor) {
            Ok(bytes) => bytes,
            Err(_) => return None,
        },
        None => return None,
    };
    let decoded = match serde_json::from_slice::<Value>(&bytes) {
        Ok(decoded) => decoded,
        Err(_) => return None,
    };
    let offset = decoded.get("o").and_then(Value::as_u64);
    match offset {
        Some(offset) => match usize::try_from(offset) {
            Ok(offset) => Some(offset),
            Err(_) => None,
        },
        None => None,
    }
}

fn list_events(params: &Params) -> Result<Value, RpcError> {
    let offset = match params.get("cursor") {
        None | Some(Value::Null) => 0,
        Some(cursor) => decode_event_offset(cursor)
            .ok_or_else(|| RpcError::new(-32602, "Invalid events/list cursor"))?,
    };
    let events = events::descriptors(false)
        .into_iter()
        .skip(offset)
        .collect::<Vec<_>>();
    Ok(json!({"events":events}))
}

fn subscription(params: &Params) -> Result<Subscription<'_>, RpcError> {
    let invalid = || RpcError::new(-32602, "Invalid params");
    let arguments = params.get("arguments");
    if arguments.is_some_and(|given| !given.is_object()) {
        return Err(invalid());
    }
    Ok(Subscription {
        name: params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(invalid)?,
        arguments,
        cursor: match params.get("cursor") {
            None | Some(Value::Null) => None,
            Some(cursor) => Some(cursor.as_str().ok_or_else(invalid)?),
        },
        max_age_ms: match params.get("maxAgeMs") {
            None => None,
            Some(age) => Some(age.as_i64().filter(|age| *age >= 0).ok_or_else(invalid)?),
        },
    })
}

fn event_limit(limit: &Value) -> Result<usize, RpcError> {
    let raw = limit.as_u64().filter(|limit| *limit > 0);
    match raw {
        Some(raw) => match usize::try_from(raw.min(events::MAX_EVENTS)) {
            Ok(limit) => Ok(limit),
            Err(_) => Err(RpcError::new(-32602, "Invalid params")),
        },
        None => Err(RpcError::new(-32602, "Invalid params")),
    }
}

async fn poll(params: &Params, context: &Context<'_>) -> Result<Value, RpcError> {
    let subscription = subscription(params)?;
    let limit = match params.get("maxEvents") {
        None => None,
        Some(limit) => Some(event_limit(limit)?),
    };
    let scope = context.scope().await?;
    events::poll(&context.server.events, &scope, &subscription, limit)
        .await
        .map_err(|error| error.rpc())
}

async fn stream(
    id: &Value,
    params: &Params,
    context: &Context<'_>,
) -> Result<impl futures_util::Stream<Item = String> + Send + 'static + use<>, RpcError> {
    let subscription = subscription(params)?;
    let scope = context.scope().await?;
    let frames = events::stream(&context.server.events, &scope, &subscription)
        .await
        .map_err(|error| error.rpc())?;
    let id = id.clone();
    Ok(frames.map(move |frame| format!("data: {}\n\n", frame.notification(&id))))
}
