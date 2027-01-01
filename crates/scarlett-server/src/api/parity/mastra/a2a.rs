use std::sync::Arc;

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{SecondsFormat, Utc};
use futures_util::{Stream, StreamExt};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

use super::{
    BoxFuture, PortError,
    scope::{ProjectScope, TrustedScope, trusted_scope},
};

#[derive(Clone, Debug, PartialEq)]
pub struct TaskSnapshot {
    pub task: Value,
    pub version: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentInfo {
    pub id: String,
    pub instructions: String,
    pub tools: Vec<AgentTool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTool {
    pub id: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StreamChunk {
    Text(String),
    Object(Value),
    Suspended {
        payload: Option<Value>,
        resume_schema: Option<Value>,
        run_id: Option<String>,
        tool_call_id: Option<String>,
        requires_approval: bool,
    },
    Failed(String),
}

pub trait AgentPort: Send + Sync + 'static {
    fn info(
        &self,
        scope: ProjectScope,
        principal_user_id: String,
        agent_id: String,
        write: bool,
    ) -> BoxFuture<Result<AgentInfo, PortError>>;

    fn generate(
        &self,
        scope: ProjectScope,
        agent_id: String,
        message: Value,
        task_id: String,
        context_id: String,
        resume: Option<ResumeRequest>,
    ) -> BoxFuture<Result<GenerateResult, PortError>>;

    fn stream(
        &self,
        scope: ProjectScope,
        agent_id: String,
        message: Value,
        task_id: String,
        context_id: String,
        resume: Option<ResumeRequest>,
    ) -> BoxFuture<Result<std::pin::Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, PortError>>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResumeRequest {
    pub run_id: String,
    pub tool_call_id: Option<String>,
    pub data: Value,
    pub requires_approval: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GenerateResult {
    pub text: Option<String>,
    pub object: Option<Value>,
    pub metadata: Option<Value>,
    pub suspended: Option<Suspension>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Suspension {
    pub payload: Option<Value>,
    pub resume_schema: Option<Value>,
    pub run_id: Option<String>,
    pub tool_call_id: Option<String>,
    pub requires_approval: bool,
}

pub trait TaskStore: Send + Sync + 'static {
    fn load(
        &self,
        scope: ProjectScope,
        agent_id: String,
        task_id: String,
    ) -> BoxFuture<Result<Option<TaskSnapshot>, PortError>>;

    fn save(
        &self,
        scope: ProjectScope,
        agent_id: String,
        task: Value,
        expected_version: Option<u64>,
        skip_if_canceled: bool,
    ) -> BoxFuture<Result<Result<TaskSnapshot, VersionConflict>, PortError>>;

    fn list(
        &self,
        scope: ProjectScope,
        agent_id: String,
    ) -> BoxFuture<Result<Vec<TaskSnapshot>, PortError>>;

    fn subscribe(
        &self,
        scope: ProjectScope,
        agent_id: String,
        task_id: String,
    ) -> BoxFuture<Result<watch::Receiver<Option<TaskSnapshot>>, PortError>>;

    fn cancel(
        &self,
        scope: ProjectScope,
        agent_id: String,
        task_id: String,
    ) -> BoxFuture<Result<(), PortError>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VersionConflict {
    pub expected: u64,
    pub current: u64,
}

pub trait PushConfigStore: Send + Sync + 'static {
    fn set(
        &self,
        scope: ProjectScope,
        agent_id: String,
        config: Value,
    ) -> BoxFuture<Result<Value, PortError>>;

    fn get(
        &self,
        scope: ProjectScope,
        agent_id: String,
        task_id: String,
        config_id: String,
    ) -> BoxFuture<Result<Option<Value>, PortError>>;

    fn list(
        &self,
        scope: ProjectScope,
        agent_id: String,
        task_id: String,
    ) -> BoxFuture<Result<Vec<Value>, PortError>>;

    fn delete(
        &self,
        scope: ProjectScope,
        agent_id: String,
        task_id: String,
        config_id: String,
    ) -> BoxFuture<Result<(), PortError>>;
}

pub trait PushSender: Send + Sync + 'static {
    fn send(
        &self,
        scope: ProjectScope,
        agent_id: String,
        task: Value,
    ) -> BoxFuture<()>;
}

pub struct NoopPushSender;

impl PushSender for NoopPushSender {
    fn send(&self, _scope: ProjectScope, _agent_id: String, _task: Value) -> BoxFuture<()> {
        Box::pin(async {})
    }
}

#[derive(Clone)]
pub struct Service {
    pub agents: Arc<dyn AgentPort>,
    pub tasks: Arc<dyn TaskStore>,
    pub push_configs: Arc<dyn PushConfigStore>,
    pub push_sender: Arc<dyn PushSender>,
}

pub fn router(service: Service) -> Router {
    Router::new()
        .route(
            "/api/.well-known/{agent_id}/agent-card.json",
            get(agent_card),
        )
        .route("/api/a2a/{agent_id}", post(execute))
        .with_state(service)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtocolVersion {
    V03,
    V1,
}

fn protocol_version(headers: &HeaderMap) -> Result<ProtocolVersion, Value> {
    let Some(value) = headers.get("a2a-version") else {
        return Ok(ProtocolVersion::V03);
    };
    let value = value.to_str().unwrap_or_default().trim();
    match value {
        "" | "0.3" => Ok(ProtocolVersion::V03),
        "1.0" => Ok(ProtocolVersion::V1),
        _ => Err(json!({
            "code": -32009,
            "message": format!("Version not supported: {value}"),
            "data": {"version": value}
        })),
    }
}

fn first_header(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    headers
        .get(name)?
        .to_str()
        .ok()?
        .split(',')
        .next()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn public_origin(headers: &HeaderMap) -> Option<String> {
    let configured = std::env::var("SCARLETT_PUBLIC_URL")
        .ok()
        .and_then(|value| url::Url::parse(value.trim()).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"));
    if let Some(url) = configured {
        return Some(url.origin().ascii_serialization());
    }
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts.next()?.to_str().ok()?;
    if hosts.next().is_some() || host.contains(['@', '/', '\\', '?', '#']) {
        return None;
    }
    let url = url::Url::parse(&format!("http://{host}")).ok()?;
    let host = url.host_str()?;
    (host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()))
    .then(|| url.origin().ascii_serialization())
}

async fn agent_card(
    State(service): State<Service>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let scope = match trusted_scope(&request) {
        Ok(scope) => scope,
        Err(error) => return error.into_response(),
    };
    let origin = public_origin(request.headers());
    let version = match protocol_version(request.headers()) {
        Ok(version) => version,
        Err(error) => {
            return card_response(
                StatusCode::BAD_REQUEST,
                json!({"jsonrpc":"2.0","id":null,"error":error}),
            );
        }
    };
    match service
        .agents
        .info(
            scope.project.clone(),
            scope.principal.user_id().to_owned(),
            agent_id.clone(),
            false,
        )
        .await
    {
        Ok(info) => {
            let url = origin.map_or_else(
                || format!("/api/a2a/{agent_id}"),
                |origin| format!("{origin}/api/a2a/{agent_id}"),
            );
            card_response(StatusCode::OK, make_card(info, url, version))
        }
        Err(error) => error.into_response(),
    }
}

fn card_response(status: StatusCode, body: Value) -> Response {
    let mut response = (status, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("A2A-Version"));
    response
}

fn make_card(info: AgentInfo, url: String, version: ProtocolVersion) -> Value {
    let skills = info
        .tools
        .iter()
        .map(|tool| {
            json!({
                "id": tool.id,
                "name": tool.id,
                "description": tool.description.clone().unwrap_or_else(|| format!("Tool: {}", tool.id)),
                "tags": ["tool"]
            })
        })
        .collect::<Vec<_>>();
    if version == ProtocolVersion::V1 {
        return json!({
            "name": info.id,
            "description": info.instructions,
            "provider": {"organization":"Mastra","url":"https://mastra.ai"},
            "version": "1.0",
            "supportedInterfaces": [
                {"url":url,"protocolBinding":"JSONRPC","protocolVersion":"0.3"},
                {"url":url,"protocolBinding":"JSONRPC","protocolVersion":"1.0"}
            ],
            "capabilities": {
                "streaming":true,
                "pushNotifications":true,
                "extensions":[],
                "extendedAgentCard":false
            },
            "defaultInputModes":["text/plain"],
            "defaultOutputModes":["text/plain"],
            "skills":skills
        });
    }
    json!({
        "name": info.id,
        "description": info.instructions,
        "url": url,
        "provider": {"organization":"Mastra","url":"https://mastra.ai"},
        "version": "1.0",
        "protocolVersion":"0.3.0",
        "additionalInterfaces":[],
        "supportsAuthenticatedExtendedCard":false,
        "security":[],
        "securitySchemes":{},
        "capabilities": {
            "streaming":true,
            "pushNotifications":true,
            "stateTransitionHistory":false,
            "extensions":[]
        },
        "defaultInputModes":["text/plain"],
        "defaultOutputModes":["text/plain"],
        "skills":skills
    })
}

async fn execute(
    State(service): State<Service>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let scope = match trusted_scope(&request) {
        Ok(scope) => scope,
        Err(error) => return error.into_response(),
    };
    if agent_id.is_empty() {
        return PortError::bad_request("Agent ID is required").into_response();
    }
    if let Err(error) = service
        .agents
        .info(
            scope.project.clone(),
            scope.principal.user_id().to_owned(),
            agent_id.clone(),
            true,
        )
        .await
    {
        return error.into_response();
    }
    let version = request.headers().get("a2a-version").cloned();
    let body = request.into_body();
    let body = match axum::body::to_bytes(body, 4_718_592).await {
        Ok(body) if body.iter().all(u8::is_ascii_whitespace) => {
            return rpc_error_response(Value::Null, rpc_error(-32700, "Parse error", None));
        }
        Ok(body) => body,
        Err(_) => {
            return rpc_error_response(
                Value::Null,
                rpc_error(-32700, "Parse error", Some(json!("Request body too large"))),
            );
        }
    };
    let envelope: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(error) => {
            return rpc_error_response(
                Value::Null,
                rpc_error(-32700, "Parse error", Some(json!(error.to_string()))),
            );
        }
    };
    let id = envelope
        .get("id")
        .filter(|id| id.is_string() || id.is_number())
        .cloned()
        .unwrap_or(Value::Null);
    let object = envelope.as_object();
    let valid_envelope = object.is_some_and(|object| {
        object.get("jsonrpc") == Some(&json!("2.0"))
            && object.get("method").is_some_and(Value::is_string)
            && !id.is_null()
    });
    if !valid_envelope {
        return rpc_error_response(
            id,
            rpc_error(
                -32600,
                "Invalid Request",
                Some(json!([{"path":[],"message":"Invalid JSON-RPC request"}])),
            ),
        );
    }
    let requested_method = envelope["method"].as_str().unwrap_or_default();
    let version = match version
        .as_ref()
        .map(|_| protocol_version(&request_headers(&version)))
        .unwrap_or(Ok(ProtocolVersion::V03))
    {
        Ok(version) => version,
        Err(error) => return rpc_error_response(id, error),
    };
    let Some((method, v1_name)) = resolve_method(requested_method) else {
        return rpc_error_response(
            id,
            rpc_error(
                -32601,
                "Method not found",
                Some(json!([{"path":["method"],"message":"Invalid method"}])),
            ),
        );
    };
    if v1_name && version != ProtocolVersion::V1 {
        return rpc_error_response(
            id,
            rpc_error(-32601, format!("Method not found: {requested_method}"), None),
        );
    }
    if method == "tasks/list" && version != ProtocolVersion::V1 {
        return rpc_error_response(
            id,
            rpc_error(-32601, "Method not found: tasks/list", None),
        );
    }
    let params = envelope.get("params").cloned().unwrap_or_else(|| json!({}));
    if let Err(issues) = validate_params(method, v1_name, &params) {
        return rpc_error_response(id, rpc_error(-32602, "Invalid params", Some(issues)));
    }
    let params = if version == ProtocolVersion::V1 {
        normalize_v1_params(method, params)
    } else {
        params
    };
    if matches!(method, "message/send" | "message/stream") {
        if let Err(message) = validate_message(&params) {
            return rpc_error_response(id, rpc_error(-32602, message, None));
        }
    }
    let task_id = task_id_from_params(&params);
    if let Some(task_id) = task_id.as_deref()
        && !matches!(method, "message/send" | "message/stream" | "tasks/list")
    {
        match service
            .tasks
            .load(scope.project.clone(), agent_id.clone(), task_id.to_owned())
            .await
        {
            Ok(Some(_)) => {}
            Ok(None) => {
                return rpc_error_response(
                    id,
                    rpc_error(-32001, format!("Task not found: {task_id}"), None),
                );
            }
            Err(error) => return port_rpc_error(id, error),
        }
    }
    let context = RpcContext {
        service,
        scope,
        agent_id,
        id,
        method: method.to_owned(),
        params,
        version,
    };
    match method {
        "message/stream" => stream_response(context).await,
        "tasks/resubscribe" => resubscribe_response(context, task_id.unwrap_or_default()).await,
        _ => match dispatch(context).await {
            Ok(value) => Json(value).into_response(),
            Err(error) => error,
        },
    }
}

fn request_headers(version: &Option<HeaderValue>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Some(version) = version {
        headers.insert("a2a-version", version.clone());
    }
    headers
}

struct RpcContext {
    service: Service,
    scope: TrustedScope,
    agent_id: String,
    id: Value,
    method: String,
    params: Value,
    version: ProtocolVersion,
}

fn resolve_method(method: &str) -> Option<(&'static str, bool)> {
    Some(match method {
        "message/send" => ("message/send", false),
        "SendMessage" => ("message/send", true),
        "message/stream" => ("message/stream", false),
        "SendStreamingMessage" => ("message/stream", true),
        "tasks/get" => ("tasks/get", false),
        "GetTask" => ("tasks/get", true),
        "tasks/list" | "ListTasks" => ("tasks/list", method == "ListTasks"),
        "tasks/cancel" => ("tasks/cancel", false),
        "CancelTask" => ("tasks/cancel", true),
        "tasks/resubscribe" => ("tasks/resubscribe", false),
        "SubscribeToTask" => ("tasks/resubscribe", true),
        "tasks/pushNotificationConfig/set" => ("tasks/pushNotificationConfig/set", false),
        "CreateTaskPushNotificationConfig" => ("tasks/pushNotificationConfig/set", true),
        "tasks/pushNotificationConfig/get" => ("tasks/pushNotificationConfig/get", false),
        "GetTaskPushNotificationConfig" => ("tasks/pushNotificationConfig/get", true),
        "tasks/pushNotificationConfig/list" => ("tasks/pushNotificationConfig/list", false),
        "ListTaskPushNotificationConfigs" => ("tasks/pushNotificationConfig/list", true),
        "tasks/pushNotificationConfig/delete" => ("tasks/pushNotificationConfig/delete", false),
        "DeleteTaskPushNotificationConfig" => ("tasks/pushNotificationConfig/delete", true),
        "agent/getAuthenticatedExtendedCard" => ("agent/getAuthenticatedExtendedCard", false),
        "GetExtendedAgentCard" => ("agent/getAuthenticatedExtendedCard", true),
        _ => return None,
    })
}

fn rpc_error(code: i64, message: impl Into<String>, data: Option<Value>) -> Value {
    let mut error = json!({"code":code,"message":message.into()});
    if let Some(data) = data {
        error["data"] = data;
    }
    error
}

fn rpc_error_response(id: Value, error: Value) -> Response {
    Json(json!({"jsonrpc":"2.0","id":id,"error":error})).into_response()
}

fn rpc_success(id: Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

fn port_rpc_error(id: Value, error: PortError) -> Response {
    rpc_error_response(
        id,
        rpc_error(-32603, format!("{}. Retry the request.", error.message), None),
    )
}

fn issue(path: &[&str], message: &str) -> Value {
    json!({"path":path,"message":message})
}

fn validate_params(method: &str, v1: bool, params: &Value) -> Result<(), Value> {
    let object = params.as_object();
    let required_string = |key: &str| {
        object
            .and_then(|object| object.get(key))
            .is_some_and(|value| value.as_str().is_some_and(|value| !value.is_empty()))
    };
    let valid = match method {
        "message/send" | "message/stream" => object.is_some_and(|object| object.contains_key("message")),
        "tasks/get" | "tasks/cancel" | "tasks/resubscribe" | "tasks/pushNotificationConfig/list" => {
            if v1 && method == "tasks/pushNotificationConfig/list" {
                required_string("taskId")
            } else {
                required_string("id")
            }
        }
        "tasks/list" => object.is_some_and(|object| {
            object.get("pageSize").is_none_or(|value| {
                value.as_u64().is_some_and(|size| (1..=100).contains(&size))
            }) && object.get("historyLength").is_none_or(|value| {
                value.as_u64().is_some()
            })
        }),
        "tasks/pushNotificationConfig/set" => {
            required_string("taskId")
                && (if v1 {
                    required_string("url")
                } else {
                    object.is_some_and(|object| {
                        object
                            .get("pushNotificationConfig")
                            .and_then(Value::as_object)
                            .is_some_and(|config| {
                                config.get("url").and_then(Value::as_str).is_some()
                            })
                    })
                })
        }
        "tasks/pushNotificationConfig/get" | "tasks/pushNotificationConfig/delete" => {
            if v1 {
                required_string("taskId") && required_string("id")
            } else {
                required_string("id")
                    && (method != "tasks/pushNotificationConfig/delete"
                        || required_string("pushNotificationConfigId"))
            }
        }
        "agent/getAuthenticatedExtendedCard" => true,
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(json!([issue(&["params"], "Invalid params")]))
    }
}

fn validate_message(params: &Value) -> Result<(), String> {
    let Some(message) = params.get("message").and_then(Value::as_object) else {
        return Err("Required".to_owned());
    };
    if message.get("kind").and_then(Value::as_str) != Some("message") {
        return Err("Invalid input: expected \"message\"".to_owned());
    }
    if !matches!(
        message.get("role").and_then(Value::as_str),
        Some("user" | "agent")
    ) {
        return Err("Invalid option: expected one of \"user\"|\"agent\"".to_owned());
    }
    if !message.get("messageId").is_some_and(Value::is_string) {
        return Err("Invalid input: expected string".to_owned());
    }
    let Some(parts) = message.get("parts").and_then(Value::as_array) else {
        return Err("Invalid input: expected array".to_owned());
    };
    for part in parts {
        let Some(part) = part.as_object() else {
            return Err("Invalid input".to_owned());
        };
        match part.get("kind").and_then(Value::as_str) {
            Some("text") if part.get("text").is_some_and(Value::is_string) => {}
            Some("data") if part.get("data").is_some_and(Value::is_object) => {}
            Some("file")
                if part
                    .get("file")
                    .and_then(Value::as_object)
                    .is_some_and(|file| {
                        file.contains_key("bytes") || file.contains_key("uri")
                    }) => {}
            _ => return Err("Invalid message part".to_owned()),
        }
    }
    Ok(())
}

fn normalize_v1_params(method: &str, params: Value) -> Value {
    let Some(mut object) = params.as_object().cloned() else {
        return params;
    };
    match method {
        "tasks/pushNotificationConfig/set" => {
            if !object.contains_key("pushNotificationConfig") {
                let task_id = object.remove("taskId").unwrap_or(Value::Null);
                object.remove("tenant");
                object.insert("taskId".to_owned(), task_id);
                object.insert("pushNotificationConfig".to_owned(), Value::Object(object.clone()));
                if let Some(config) = object.get_mut("pushNotificationConfig") {
                    config.as_object_mut().map(|config| {
                        config.remove("taskId");
                        config.remove("pushNotificationConfig");
                    });
                }
            }
        }
        "tasks/pushNotificationConfig/get" | "tasks/pushNotificationConfig/delete" => {
            if let Some(task_id) = object.remove("taskId") {
                let config_id = object.remove("id").unwrap_or(Value::Null);
                object.insert("id".to_owned(), task_id);
                object.insert("pushNotificationConfigId".to_owned(), config_id);
            }
        }
        "tasks/pushNotificationConfig/list" => {
            if let Some(task_id) = object.remove("taskId") {
                object.insert("id".to_owned(), task_id);
            }
        }
        _ => {}
    }
    if let Some(message) = object.get_mut("message").and_then(Value::as_object_mut) {
        message.insert("kind".to_owned(), json!("message"));
        let role = message.get("role").and_then(Value::as_str) == Some("ROLE_AGENT");
        message.insert("role".to_owned(), json!(if role { "agent" } else { "user" }));
        if let Some(parts) = message.get_mut("parts").and_then(Value::as_array_mut) {
            for part in parts {
                *part = normalize_v1_part(part.take());
            }
        }
    }
    if let Some(configuration) = object.get_mut("configuration").and_then(Value::as_object_mut) {
        if let Some(immediate) = configuration.remove("returnImmediately") {
            configuration.insert(
                "blocking".to_owned(),
                json!(!immediate.as_bool().unwrap_or(false)),
            );
        }
        if let Some(config) = configuration.remove("taskPushNotificationConfig") {
            configuration.insert("pushNotificationConfig".to_owned(), config);
        }
    }
    Value::Object(object)
}

fn normalize_v1_part(part: Value) -> Value {
    let Some(object) = part.as_object() else {
        return part;
    };
    let metadata = object.get("metadata").cloned();
    let mut normalized = if let Some(text) = object.get("text") {
        json!({"kind":"text","text":text})
    } else if let Some(raw) = object.get("raw") {
        json!({"kind":"file","file":{"bytes":raw,"mimeType":object.get("mediaType"),"name":object.get("filename")}})
    } else if let Some(url) = object.get("url") {
        json!({"kind":"file","file":{"uri":url,"mimeType":object.get("mediaType"),"name":object.get("filename")}})
    } else {
        json!({"kind":"data","data":object.get("data")})
    };
    if let Some(metadata) = metadata {
        normalized["metadata"] = metadata;
    }
    normalized
}

fn task_id_from_params(params: &Value) -> Option<String> {
    params
        .get("id")
        .or_else(|| params.get("taskId"))
        .or_else(|| params.get("message")?.get("taskId"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn state(task: &Value) -> &str {
    task.pointer("/status/state").and_then(Value::as_str).unwrap_or("")
}

fn terminal(task: &Value) -> bool {
    matches!(state(task), "completed" | "failed" | "canceled" | "rejected")
}

fn interrupted(task: &Value) -> bool {
    matches!(state(task), "input-required" | "auth-required")
}

fn message(task_id: &str, context_id: &str, text: &str) -> Value {
    json!({
        "messageId":Uuid::new_v4().to_string(),
        "kind":"message",
        "role":"agent",
        "taskId":task_id,
        "contextId":context_id,
        "parts":[{"kind":"text","text":text}]
    })
}

fn set_status(task: &mut Value, next_state: &str, status_message: Option<Value>) {
    let status = task["status"].as_object_mut().expect("task status");
    status.insert("state".to_owned(), json!(next_state));
    status.insert("timestamp".to_owned(), json!(now()));
    if let Some(status_message) = status_message {
        status.insert("message".to_owned(), status_message);
    } else {
        status.remove("message");
    }
}

async fn dispatch(context: RpcContext) -> Result<Value, Response> {
    let RpcContext {
        service,
        scope,
        agent_id,
        id,
        method,
        params,
        version,
    } = context;
    let scope = scope.project;
    let result = match method.as_str() {
        "tasks/get" => {
            let task_id = params["id"].as_str().unwrap_or_default().to_owned();
            match service.tasks.load(scope.clone(), agent_id.clone(), task_id.clone()).await {
                Ok(Some(snapshot)) => {
                    let mut task = snapshot.task;
                    limit_history(&mut task, params.get("historyLength").and_then(Value::as_u64));
                    convert_result(task, &method, version, &params)
                }
                Ok(None) => return Err(task_not_found(id, &task_id)),
                Err(error) => return Err(port_rpc_error(id, error)),
            }
        }
        "tasks/list" => match list_tasks(&service, scope, agent_id, &params).await {
            Ok(result) => result,
            Err(error) => return Err(port_rpc_error(id, error)),
        },
        "tasks/cancel" => match cancel_task(&service, scope, agent_id, &params).await {
            Ok(task) => convert_result(task, &method, version, &params),
            Err(error) => return Err(error.into_response(id)),
        },
        "tasks/pushNotificationConfig/set" => {
            let task_id = params["taskId"].as_str().unwrap_or_default().to_owned();
            let mut config = params["pushNotificationConfig"].clone();
            if config.get("id").is_none() {
                config["id"] = json!(task_id);
            }
            let stored = json!({"taskId":task_id,"pushNotificationConfig":config});
            match service.push_configs.set(scope, agent_id, stored).await {
                Ok(config) => convert_push_result(config, &method, version, &params),
                Err(error) => return Err(port_rpc_error(id, error)),
            }
        }
        "tasks/pushNotificationConfig/get" => {
            let task_id = params["id"].as_str().unwrap_or_default().to_owned();
            let config_id = params
                .get("pushNotificationConfigId")
                .and_then(Value::as_str)
                .unwrap_or(&task_id)
                .to_owned();
            match service.push_configs.get(scope, agent_id, task_id, config_id.clone()).await {
                Ok(Some(config)) => convert_push_result(config, &method, version, &params),
                Ok(None) => {
                    return Err(rpc_error_response(
                        id,
                        rpc_error(-32001, format!("Push notification config not found: {config_id}"), None),
                    ));
                }
                Err(error) => return Err(port_rpc_error(id, error)),
            }
        }
        "tasks/pushNotificationConfig/list" => {
            let task_id = params["id"].as_str().unwrap_or_default().to_owned();
            match service.push_configs.list(scope, agent_id, task_id).await {
                Ok(configs) => convert_push_result(Value::Array(configs), &method, version, &params),
                Err(error) => return Err(port_rpc_error(id, error)),
            }
        }
        "tasks/pushNotificationConfig/delete" => {
            let task_id = params["id"].as_str().unwrap_or_default().to_owned();
            let config_id = params["pushNotificationConfigId"].as_str().unwrap_or_default().to_owned();
            match service.push_configs.delete(scope, agent_id, task_id, config_id).await {
                Ok(()) => Value::Null,
                Err(error) => return Err(port_rpc_error(id, error)),
            }
        }
        "message/send" => match send_message(&service, scope, agent_id, &params).await {
            Ok(task) => {
                let mut task = task;
                limit_history(
                    &mut task,
                    params.pointer("/configuration/historyLength").and_then(Value::as_u64),
                );
                convert_result(task, &method, version, &params)
            }
            Err(error) => return Err(error.into_response(id)),
        },
        "agent/getAuthenticatedExtendedCard" => {
            return Err(rpc_error_response(
                id,
                rpc_error(-32004, format!("Unsupported operation: {method}"), None),
            ));
        }
        _ => {
            return Err(rpc_error_response(
                id,
                rpc_error(-32601, format!("Method not found: {method}"), None),
            ));
        }
    };
    Ok(rpc_success(id, result))
}

enum RpcFailure {
    Json(Value),
    Port(PortError),
}

impl RpcFailure {
    fn into_response(self, id: Value) -> Response {
        match self {
            Self::Json(error) => rpc_error_response(id, error),
            Self::Port(error) => port_rpc_error(id, error),
        }
    }
}

fn task_not_found(id: Value, task_id: &str) -> Response {
    rpc_error_response(
        id,
        rpc_error(-32001, format!("Task not found: {task_id}"), None),
    )
}

async fn list_tasks(
    service: &Service,
    scope: ProjectScope,
    agent_id: String,
    params: &Value,
) -> Result<Value, PortError> {
    let snapshots = service.tasks.list(scope, agent_id).await?;
    let page_size = params.get("pageSize").and_then(Value::as_u64).unwrap_or(50) as usize;
    let offset = params
        .get("pageToken")
        .and_then(Value::as_str)
        .and_then(|token| token.parse::<usize>().ok())
        .unwrap_or(0);
    let context_id = params.get("contextId").and_then(Value::as_str);
    let status = params.get("status").and_then(Value::as_str).map(|status| {
        status
            .strip_prefix("TASK_STATE_")
            .unwrap_or(status)
            .to_lowercase()
            .replace('_', "-")
    });
    let after = params
        .get("statusTimestampAfter")
        .and_then(Value::as_str)
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok());
    let include_artifacts = params
        .get("includeArtifacts")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let history_length = params.get("historyLength").and_then(Value::as_u64);
    let matching = snapshots
        .into_iter()
        .filter(|snapshot| {
            context_id.is_none_or(|context| snapshot.task["contextId"] == context)
                && status.as_deref().is_none_or(|status| state(&snapshot.task) == status)
                && after.as_ref().is_none_or(|after| {
                    snapshot
                        .task
                        .pointer("/status/timestamp")
                        .and_then(Value::as_str)
                        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                        .is_some_and(|timestamp| timestamp >= *after)
                })
        })
        .collect::<Vec<_>>();
    let total = matching.len();
    let tasks = matching
        .into_iter()
        .skip(offset)
        .take(page_size)
        .map(|snapshot| {
            let mut task = snapshot.task;
            if !include_artifacts {
                task.as_object_mut().map(|task| task.remove("artifacts"));
            }
            limit_history(&mut task, history_length);
            convert_result(task, "tasks/list", ProtocolVersion::V1, params)
        })
        .collect::<Vec<_>>();
    let next = offset + tasks.len();
    Ok(json!({
        "tasks":tasks,
        "nextPageToken":if next < total { next.to_string() } else { String::new() },
        "pageSize":page_size,
        "totalSize":total
    }))
}

async fn cancel_task(
    service: &Service,
    scope: ProjectScope,
    agent_id: String,
    params: &Value,
) -> Result<Value, RpcFailure> {
    let task_id = params["id"].as_str().unwrap_or_default();
    for _ in 0..2 {
        let snapshot = service
            .tasks
            .load(scope.clone(), agent_id.clone(), task_id.to_owned())
            .await
            .map_err(RpcFailure::Port)?
            .ok_or_else(|| {
                RpcFailure::Json(rpc_error(-32001, format!("Task not found: {task_id}"), None))
            })?;
        if terminal(&snapshot.task) {
            return Err(RpcFailure::Json(rpc_error(
                -32002,
                format!("Task not cancelable: {task_id}"),
                None,
            )));
        }
        service
            .tasks
            .cancel(scope.clone(), agent_id.clone(), task_id.to_owned())
            .await
            .map_err(RpcFailure::Port)?;
        let mut task = snapshot.task.clone();
        let context_id = task["contextId"].as_str().unwrap_or_default().to_owned();
        set_status(
            &mut task,
            "canceled",
            Some(message(task_id, &context_id, "Task cancelled by request.")),
        );
        match service
            .tasks
            .save(
                scope.clone(),
                agent_id.clone(),
                task,
                Some(snapshot.version),
                false,
            )
            .await
            .map_err(RpcFailure::Port)?
        {
            Ok(saved) => {
                notify_push(service, &scope, &agent_id, Some(&snapshot.task), &saved.task).await;
                return Ok(saved.task);
            }
            Err(_) => continue,
        }
    }
    Err(RpcFailure::Json(rpc_error(
        -32600,
        format!("Task {task_id} was updated concurrently. Retry the request."),
        None,
    )))
}

async fn send_message(
    service: &Service,
    scope: ProjectScope,
    agent_id: String,
    params: &Value,
) -> Result<Value, RpcFailure> {
    let prepared = prepare_message(service, scope.clone(), agent_id.clone(), params).await?;
    if params.pointer("/configuration/blocking").and_then(Value::as_bool) == Some(false) {
        return Ok(prepared.snapshot.task);
    }
    let result = service
        .agents
        .generate(
            scope.clone(),
            agent_id.clone(),
            params["message"].clone(),
            prepared.task_id.clone(),
            prepared.context_id.clone(),
            prepared.resume,
        )
        .await;
    execute_result(service, scope, agent_id, prepared.snapshot, result).await
}

struct PreparedMessage {
    snapshot: TaskSnapshot,
    task_id: String,
    context_id: String,
    resume: Option<ResumeRequest>,
}

async fn prepare_message(
    service: &Service,
    scope: ProjectScope,
    agent_id: String,
    params: &Value,
) -> Result<PreparedMessage, RpcFailure> {
    let input = &params["message"];
    let requested_id = input.get("taskId").and_then(Value::as_str);
    let task_id = requested_id
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let existing = service
        .tasks
        .load(scope.clone(), agent_id.clone(), task_id.clone())
        .await
        .map_err(RpcFailure::Port)?;
    let context_id = existing
        .as_ref()
        .and_then(|snapshot| snapshot.task["contextId"].as_str().map(str::to_owned))
        .or_else(|| input.get("contextId").and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    if params.pointer("/configuration/blocking").and_then(Value::as_bool) == Some(false)
        && existing.as_ref().is_some_and(|snapshot| state(&snapshot.task) == "working")
    {
        let snapshot = existing.expect("checked existing task");
        return Ok(PreparedMessage {
            snapshot,
            task_id,
            context_id,
            resume: None,
        });
    }
    let resume = existing.as_ref().and_then(|snapshot| {
        if interrupted(&snapshot.task) {
            let metadata = snapshot.task.get("metadata");
            Some(ResumeRequest {
                run_id: metadata
                    .and_then(|metadata| metadata.get("suspendedRunId"))
                    .and_then(Value::as_str)
                    .unwrap_or(&task_id)
                    .to_owned(),
                tool_call_id: metadata
                    .and_then(|metadata| metadata.get("suspendedToolCallId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                data: resume_data(input),
                requires_approval: metadata
                    .and_then(|metadata| metadata.get("suspendedRequiresApproval"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        } else {
            None
        }
    });
    let mut snapshot = match existing {
        Some(snapshot) => snapshot,
        None => TaskSnapshot {
            task: json!({
                "id":task_id,
                "contextId":context_id,
                "status":{"state":"submitted","timestamp":now()},
                "history":[input],
                "artifacts":[],
                "metadata":{"resourceId":agent_id},
                "kind":"task"
            }),
            version: 0,
        },
    };
    if terminal(&snapshot.task) {
        return Err(RpcFailure::Json(rpc_error(
            -32004,
            format!(
                "Task {task_id} is in terminal state {} and cannot be restarted.",
                state(&snapshot.task)
            ),
            None,
        )));
    }
    if snapshot.version != 0 {
        snapshot
            .task
            .get("history")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        snapshot.task["history"]
            .as_array_mut()
            .expect("task history")
            .push(input.clone());
    }
    set_status(
        &mut snapshot.task,
        "working",
        Some(message(&task_id, &context_id, "Generating response...")),
    );
    if let Some(config) = params.pointer("/configuration/pushNotificationConfig") {
        let mut config = config.clone();
        if config.get("id").is_none() {
            config["id"] = json!(task_id);
        }
        service
            .push_configs
            .set(
                scope.clone(),
                agent_id.clone(),
                json!({"taskId":task_id,"pushNotificationConfig":config}),
            )
            .await
            .map_err(RpcFailure::Port)?;
    }
    snapshot = service
        .tasks
        .save(
            scope,
            agent_id,
            snapshot.task,
            (snapshot.version != 0).then_some(snapshot.version),
            true,
        )
        .await
        .map_err(RpcFailure::Port)?
        .map_err(|_| {
            RpcFailure::Json(rpc_error(
                -32600,
                format!("Task {task_id} was updated concurrently. Retry the request."),
                None,
            ))
        })?;
    Ok(PreparedMessage {
        snapshot,
        task_id,
        context_id,
        resume,
    })
}

fn resume_data(input: &Value) -> Value {
    if let Some(data) = input
        .get("parts")
        .and_then(Value::as_array)
        .and_then(|parts| {
            parts.iter().find_map(|part| {
                (part.get("kind") == Some(&json!("data"))).then(|| part.get("data")).flatten()
            })
        })
    {
        return data.clone();
    }
    let text = input
        .get("parts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|part| part.get("kind") == Some(&json!("text")))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    serde_json::from_str(text.trim()).unwrap_or_else(|_| json!(text))
}

async fn execute_result(
    service: &Service,
    scope: ProjectScope,
    agent_id: String,
    prepared: TaskSnapshot,
    result: Result<GenerateResult, PortError>,
) -> Result<Value, RpcFailure> {
    let task_id = prepared.task["id"].as_str().unwrap_or_default().to_owned();
    let mut current = match result {
        Ok(result) => {
            let mut task = prepared.task;
            if let Some(text) = result.text.filter(|text| !text.is_empty()) {
                let update = artifact_update(&task, Some(&text), None, true, false);
                apply_artifact(&mut task, update);
            }
            if let Some(data) = result.object {
                let update = artifact_update(&task, None, Some(&data), true, false);
                apply_artifact(&mut task, update);
            }
            if let Some(suspension) = result.suspended {
                apply_suspension(&mut task, suspension);
            } else {
                set_status(&mut task, "completed", None);
                clear_suspension(&mut task);
                if let Some(metadata) = result.metadata {
                    task["metadata"]["execution"] = metadata;
                }
            }
            task
        }
        Err(error) => {
            let mut task = service
                .tasks
                .load(scope.clone(), agent_id.clone(), task_id.clone())
                .await
                .map_err(RpcFailure::Port)?
                .map_or(prepared.task, |snapshot| snapshot.task);
            if state(&task) == "canceled" {
                return Ok(task);
            }
            let context_id = task["contextId"].as_str().unwrap_or_default().to_owned();
            set_status(
                &mut task,
                "failed",
                Some(message(
                    &task_id,
                    &context_id,
                    &format!("Handler failed: {}", error.message),
                )),
            );
            if save_current(service, &scope, &agent_id, task).await.is_err() {}
            return Err(RpcFailure::Port(error));
        }
    };
    current = save_current(service, &scope, &agent_id, current)
        .await
        .map_err(RpcFailure::Port)?;
    Ok(current)
}

async fn save_current(
    service: &Service,
    scope: &ProjectScope,
    agent_id: &str,
    task: Value,
) -> Result<Value, PortError> {
    let task_id = task["id"].as_str().unwrap_or_default().to_owned();
    let previous = service
        .tasks
        .load(scope.clone(), agent_id.to_owned(), task_id)
        .await?
        .map(|snapshot| snapshot.task);
    let snapshot = service
        .tasks
        .save(
            scope.clone(),
            agent_id.to_owned(),
            task,
            None,
            true,
        )
        .await?
        .map_err(|conflict| {
            PortError::new(
                StatusCode::CONFLICT,
                format!(
                    "Task version conflict: expected {}, received {}. Retry the request.",
                    conflict.expected, conflict.current
                ),
            )
        })?;
    if previous.as_ref().map(|task| state(task)) != Some(state(&snapshot.task)) {
        notify_push(service, scope, agent_id, previous.as_ref(), &snapshot.task).await;
    }
    Ok(snapshot.task)
}

async fn notify_push(
    service: &Service,
    scope: &ProjectScope,
    agent_id: &str,
    previous: Option<&Value>,
    task: &Value,
) {
    if !matches!(
        state(task),
        "completed" | "failed" | "canceled" | "rejected" | "input-required" | "auth-required"
    ) {
        return;
    }
    if previous.is_some_and(|previous| state(previous) == state(task)) {
        return;
    }
    service
        .push_sender
        .send(scope.clone(), agent_id.to_owned(), task.clone())
        .await;
}

fn artifact_update(task: &Value, text: Option<&str>, data: Option<&Value>, last: bool, append: bool) -> Value {
    let task_id = task["id"].as_str().unwrap_or_default();
    let context_id = task["contextId"].as_str().unwrap_or_default();
    if text.is_some() {
        let mut update = json!({
            "kind":"artifact-update","taskId":task_id,"contextId":context_id,"lastChunk":last,
            "artifact":{"artifactId":format!("{task_id}:response:text"),"name":"response.txt","parts":[{"kind":"text","text":text}]}
        });
        if append {
            update["append"] = json!(true);
        }
        update
    } else {
        json!({
            "kind":"artifact-update","taskId":task_id,"contextId":context_id,"lastChunk":last,
            "artifact":{"artifactId":format!("{task_id}:response:data"),"name":"response.json","parts":[{"kind":"data","data":data}]}
        })
    }
}

fn apply_artifact(task: &mut Value, update: Value) {
    let artifact = update["artifact"].clone();
    let artifacts = task["artifacts"].as_array_mut().expect("task artifacts");
    if let Some(existing) = artifacts.iter_mut().find(|item| item["name"] == artifact["name"]) {
        if update.get("append").and_then(Value::as_bool) == Some(true) {
            existing["parts"]
                .as_array_mut()
                .expect("artifact parts")
                .extend(artifact["parts"].as_array().cloned().unwrap_or_default());
        } else {
            *existing = artifact;
        }
    } else {
        artifacts.push(artifact);
    }
}

fn apply_suspension(task: &mut Value, suspension: Suspension) {
    let task_id = task["id"].as_str().unwrap_or_default().to_owned();
    let context_id = task["contextId"].as_str().unwrap_or_default().to_owned();
    let prompt = suspension
        .payload
        .as_ref()
        .and_then(|payload| payload.get("message"))
        .or_else(|| suspension.payload.as_ref()?.get("suspendPayload")?.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("Additional input is required to continue this task.");
    let mut parts = vec![json!({"kind":"text","text":prompt})];
    let mut data = Map::new();
    if let Some(payload) = suspension.payload.clone() {
        data.insert("suspendPayload".to_owned(), payload.clone());
        if let Some(tool_call_id) = payload.get("toolCallId").and_then(Value::as_str) {
            task["metadata"]["suspendedToolCallId"] = json!(tool_call_id);
        }
        if payload.get("toolCallId").is_some() && payload.get("suspendPayload").is_none() {
            task["metadata"]["suspendedRequiresApproval"] = json!(true);
        }
    }
    if let Some(schema) = suspension.resume_schema {
        data.insert("resumeSchema".to_owned(), schema);
    }
    if !data.is_empty() {
        parts.push(json!({"kind":"data","data":data}));
    }
    let mut status_message = message(&task_id, &context_id, prompt);
    status_message["parts"] = Value::Array(parts);
    set_status(task, "input-required", Some(status_message));
    task["metadata"]["suspendedRunId"] = json!(suspension.run_id.unwrap_or(task_id));
}

fn clear_suspension(task: &mut Value) {
    if let Some(metadata) = task.get_mut("metadata").and_then(Value::as_object_mut) {
        metadata.remove("suspendedRunId");
        metadata.remove("suspendedToolCallId");
        metadata.remove("suspendedRequiresApproval");
    }
}

fn limit_history(task: &mut Value, length: Option<u64>) {
    let Some(length) = length else {
        return;
    };
    let Some(history) = task.get_mut("history").and_then(Value::as_array_mut) else {
        return;
    };
    if length == 0 {
        history.clear();
    } else if history.len() > length as usize {
        *history = history.split_off(history.len() - length as usize);
    }
}

fn sse_response(receiver: mpsc::Receiver<Result<String, std::convert::Infallible>>) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::CONNECTION, "keep-alive")
        .body(Body::from_stream(futures_util::stream::unfold(
            receiver,
            |mut receiver| async {
                receiver.recv().await.map(|event| (event, receiver))
            },
        )))
        .expect("valid SSE response")
}

async fn stream_response(context: RpcContext) -> Response {
    let RpcContext {
        service,
        scope,
        agent_id,
        id,
        params,
        version,
        ..
    } = context;
    let scope = scope.project;
    let prepared = match prepare_message(&service, scope.clone(), agent_id.clone(), &params).await {
        Ok(prepared) => prepared,
        Err(error) => return error.into_response(id),
    };
    let result = service
        .agents
        .stream(
            scope.clone(),
            agent_id.clone(),
            params["message"].clone(),
            prepared.task_id.clone(),
            prepared.context_id.clone(),
            prepared.resume,
        )
        .await;
    let mut chunks = match result {
        Ok(chunks) => chunks,
        Err(error) => return port_rpc_error(id, error),
    };
    let (sender, receiver) = mpsc::channel(16);
    tokio::spawn(async move {
        let send = |value: Value| {
            let sender = sender.clone();
            async move {
                let _ = sender.send(Ok(sse(&value))).await;
            }
        };
        let mut task = prepared.snapshot.task;
        send(rpc_success(id.clone(), convert_result(task.clone(), "message/stream", version, &params))).await;
        let mut pending = None::<String>;
        let mut saw_text = false;
        let mut object = None::<Value>;
        let mut suspension = None::<Suspension>;
        let mut canceled = false;
        let mut failed = false;
        while let Some(chunk) = chunks.next().await {
            let latest = service.tasks.load(scope.clone(), agent_id.clone(), prepared.task_id.clone()).await.ok().flatten();
            if latest.as_ref().is_some_and(|snapshot| state(&snapshot.task) == "canceled") {
                task = latest.expect("latest task").task;
                canceled = true;
                break;
            }
            match chunk {
                StreamChunk::Text(text) => {
                    if let Some(previous) = pending.replace(text) {
                        let update = artifact_update(&task, Some(&previous), None, false, saw_text);
                        apply_artifact(&mut task, update.clone());
                        match save_current(&service, &scope, &agent_id, task.clone()).await {
                            Ok(saved) => {
                                task = saved;
                                if state(&task) == "canceled" {
                                    canceled = true;
                                    break;
                                }
                                send(rpc_success(id.clone(), convert_result(update, "message/stream", version, &params))).await;
                                saw_text = true;
                            }
                            Err(error) => {
                                let _ = sender.send(Ok(format!("data: {}\n\n", json!({"jsonrpc":"2.0","id":id,"error":rpc_error(-32603,error.message,None)})))).await;
                                return;
                            }
                        }
                    }
                }
                StreamChunk::Object(value) => object = Some(value),
                StreamChunk::Suspended { payload, resume_schema, run_id, tool_call_id, requires_approval } => {
                    suspension = Some(Suspension { payload, resume_schema, run_id, tool_call_id, requires_approval });
                }
                StreamChunk::Failed(error) => {
                    let latest = service
                        .tasks
                        .load(scope.clone(), agent_id.clone(), prepared.task_id.clone())
                        .await
                        .ok()
                        .flatten();
                    if let Some(snapshot) = latest
                        && state(&snapshot.task) == "canceled"
                    {
                        task = snapshot.task;
                        canceled = true;
                        break;
                    }
                    let context_id = task["contextId"].as_str().unwrap_or_default().to_owned();
                    set_status(
                        &mut task,
                        "failed",
                        Some(message(
                            &prepared.task_id,
                            &context_id,
                            &format!("Handler failed: {error}"),
                        )),
                    );
                    if let Ok(saved) = save_current(&service, &scope, &agent_id, task.clone()).await {
                        task = saved;
                    }
                    failed = true;
                    break;
                }
            }
        }
        if !canceled && !failed {
            if suspension.is_none() && pending.is_none() && !saw_text {
                if let Ok(Some(snapshot)) = service.tasks.load(scope.clone(), agent_id.clone(), prepared.task_id.clone()).await {
                    task = snapshot.task;
                }
            }
            if let Some(text) = pending {
                let update = artifact_update(&task, Some(&text), None, object.is_none(), saw_text);
                apply_artifact(&mut task, update.clone());
                match save_current(&service, &scope, &agent_id, task.clone()).await {
                    Ok(saved) => {
                        task = saved;
                        if state(&task) == "canceled" { canceled = true; } else {
                            send(rpc_success(id.clone(), convert_result(update, "message/stream", version, &params))).await;
                            saw_text = true;
                        }
                    }
                    Err(error) => {
                        let _ = sender.send(Ok(format!("data: {}\n\n", json!({"jsonrpc":"2.0","id":id,"error":rpc_error(-32603,error.message,None)})))).await;
                        return;
                    }
                }
            }
            if !canceled && state(&task) != "canceled" {
                if let Some(data) = object {
                    let update = artifact_update(&task, None, Some(&data), true, false);
                    apply_artifact(&mut task, update.clone());
                    match save_current(&service, &scope, &agent_id, task.clone()).await {
                        Ok(saved) => {
                            task = saved;
                            if state(&task) == "canceled" { canceled = true; } else {
                                send(rpc_success(id.clone(), convert_result(update, "message/stream", version, &params))).await;
                            }
                        }
                        Err(error) => {
                            let error = json!({"jsonrpc":"2.0","id":id,"error":rpc_error(-32603,error.message,None)});
                            let _ = sender.send(Ok(sse(&error))).await;
                            return;
                        }
                    }
                }
                if !canceled && state(&task) != "canceled" {
                    if let Some(suspension) = suspension {
                        apply_suspension(&mut task, suspension);
                    } else {
                        set_status(&mut task, "completed", None);
                        clear_suspension(&mut task);
                    }
                    if let Ok(saved) = save_current(&service, &scope, &agent_id, task.clone()).await {
                        task = saved;
                    }
                }
            }
        }
        let final_update = json!({"kind":"status-update","taskId":prepared.task_id,"contextId":task["contextId"],"status":task["status"],"final":true});
        send(rpc_success(id, convert_result(final_update, "message/stream", version, &params))).await;
    });
    sse_response(receiver)
}

fn sse(value: &Value) -> String {
    format!("data: {}\n\n", value)
}

async fn resubscribe_response(context: RpcContext, task_id: String) -> Response {
    let RpcContext {
        service,
        scope,
        agent_id,
        id,
        params,
        version,
        ..
    } = context;
    let scope = scope.project;
    let snapshot = match service.tasks.load(scope.clone(), agent_id.clone(), task_id.clone()).await {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => return task_not_found(id, &task_id),
        Err(error) => return port_rpc_error(id, error),
    };
    if terminal(&snapshot.task) {
        return rpc_error_response(
            id,
            rpc_error(
                -32004,
                format!(
                    "Task {task_id} is in terminal state {} and cannot be subscribed to.",
                    state(&snapshot.task)
                ),
                None,
            ),
        );
    }
    let mut receiver = match service.tasks.subscribe(scope.clone(), agent_id.clone(), task_id).await {
        Ok(receiver) => receiver,
        Err(error) => return port_rpc_error(id, error),
    };
    let (sender, events) = mpsc::channel(16);
    tokio::spawn(async move {
        let mut snapshot = snapshot;
        let _ = sender.send(Ok(sse(&rpc_success(id.clone(), convert_result(snapshot.task.clone(), "tasks/resubscribe", version, &params))))).await;
        if interrupted(&snapshot.task) {
            return;
        }
        loop {
            if receiver.changed().await.is_err() {
                return;
            }
            let Some(next) = receiver.borrow_and_update().clone() else {
                continue;
            };
            if next.version <= snapshot.version {
                continue;
            }
            for update in artifact_differences(&snapshot.task, &next.task) {
                if sender.send(Ok(sse(&rpc_success(id.clone(), convert_result(update, "tasks/resubscribe", version, &params))))).await.is_err() {
                    return;
                }
            }
            let status_changed = snapshot.task.get("status") != next.task.get("status");
            let ended = terminal(&next.task) || interrupted(&next.task);
            snapshot = next;
            if status_changed {
                let update = json!({"kind":"status-update","taskId":snapshot.task["id"],"contextId":snapshot.task["contextId"],"status":snapshot.task["status"],"final":ended});
                if sender.send(Ok(sse(&rpc_success(id.clone(), convert_result(update, "tasks/resubscribe", version, &params))))).await.is_err() {
                    return;
                }
            }
            if ended {
                return;
            }
        }
    });
    sse_response(events)
}


fn convert_result(result: Value, method: &str, version: ProtocolVersion, params: &Value) -> Value {
    if version != ProtocolVersion::V1 {
        return result;
    }
    match method {
        "message/send" => {
            if result.get("kind") == Some(&json!("message")) {
                json!({"message":v1_message(&result)})
            } else {
                json!({"task":v1_task(&result, params)})
            }
        }
        "message/stream" | "tasks/resubscribe" => match result.get("kind").and_then(Value::as_str) {
            Some("status-update") => json!({"statusUpdate":{
                "taskId":result["taskId"],"contextId":result["contextId"],
                "status":v1_status(&result["status"]),"final":result["final"],"metadata":result["metadata"]
            }}),
            Some("artifact-update") => {
                let mut artifact = result["artifact"].clone();
                if let Some(parts) = artifact.get_mut("parts").and_then(Value::as_array_mut) {
                    for part in parts {
                        *part = v1_part(part.take());
                    }
                }
                json!({"artifactUpdate":{
                    "taskId":result["taskId"],"contextId":result["contextId"],"artifact":artifact,
                    "append":result["append"],"lastChunk":result["lastChunk"],"metadata":result["metadata"]
                }})
            }
            _ if result.get("kind") == Some(&json!("message")) => json!({"message":v1_message(&result)}),
            _ => json!({"task":v1_task(&result, params)}),
        },
        "tasks/get" | "tasks/cancel" => v1_task(&result, params),
        _ => result,
    }
}

fn v1_state(state: &str) -> String {
    match state {
        "submitted" => "TASK_STATE_SUBMITTED",
        "working" => "TASK_STATE_WORKING",
        "completed" => "TASK_STATE_COMPLETED",
        "failed" => "TASK_STATE_FAILED",
        "canceled" => "TASK_STATE_CANCELED",
        "input-required" => "TASK_STATE_INPUT_REQUIRED",
        "rejected" => "TASK_STATE_REJECTED",
        "auth-required" => "TASK_STATE_AUTH_REQUIRED",
        _ => "TASK_STATE_UNSPECIFIED",
    }
    .to_owned()
}

fn v1_status(status: &Value) -> Value {
    json!({"state":v1_state(status["state"].as_str().unwrap_or_default()),"message":v1_message(&status["message"]),"timestamp":status["timestamp"]})
}

fn v1_message(message: &Value) -> Value {
    if message.is_null() {
        return Value::Null;
    }
    let mut converted = message.clone();
    converted["role"] = json!(if message["role"] == "agent" { "ROLE_AGENT" } else { "ROLE_USER" });
    if let Some(parts) = converted.get_mut("parts").and_then(Value::as_array_mut) {
        for part in parts {
            *part = v1_part(part.take());
        }
    }
    converted.as_object_mut().map(|message| {
        message.remove("kind");
    });
    converted
}

fn v1_part(part: Value) -> Value {
    let metadata = part.get("metadata").cloned().unwrap_or(Value::Null);
    let mut converted = match part.get("kind").and_then(Value::as_str) {
        Some("text") => json!({"text":part["text"],"metadata":metadata}),
        Some("file") if part.pointer("/file/uri").is_some() => json!({
            "url":part.pointer("/file/uri"),"filename":part.pointer("/file/name"),
            "mediaType":part.pointer("/file/mimeType"),"metadata":metadata
        }),
        Some("file") => json!({
            "raw":part.pointer("/file/bytes"),"filename":part.pointer("/file/name"),
            "mediaType":part.pointer("/file/mimeType"),"metadata":metadata
        }),
        _ => json!({"data":part["data"],"metadata":metadata}),
    };
    if converted.get("metadata") == Some(&Value::Null) {
        converted.as_object_mut().map(|part| {
            part.remove("metadata");
        });
    }
    converted
}

fn v1_task(task: &Value, params: &Value) -> Value {
    let mut converted = task.clone();
    converted["status"] = v1_status(&task["status"]);
    if let Some(history) = converted.get_mut("history").and_then(Value::as_array_mut) {
        let length = params.get("historyLength").and_then(Value::as_u64);
        if length == Some(0) {
            history.clear();
        } else if let Some(length) = length.filter(|length| *length < history.len() as u64) {
            *history = history.split_off(history.len() - length as usize);
        }
        for message in history {
            *message = v1_message(message);
        }
    }
    if let Some(artifacts) = converted.get_mut("artifacts").and_then(Value::as_array_mut) {
        for artifact in artifacts {
            if let Some(parts) = artifact.get_mut("parts").and_then(Value::as_array_mut) {
                for part in parts {
                    *part = v1_part(part.take());
                }
            }
        }
    }
    converted.as_object_mut().map(|task| {
        task.remove("kind");
    });
    converted
}

fn convert_push_result(result: Value, method: &str, version: ProtocolVersion, params: &Value) -> Value {
    if version != ProtocolVersion::V1 || method == "tasks/pushNotificationConfig/delete" {
        return result;
    }
    if method == "tasks/pushNotificationConfig/list" {
        let configs = result.as_array().cloned().unwrap_or_default();
        let page_size = params.get("pageSize").and_then(Value::as_u64).unwrap_or(50) as usize;
        let offset = params
            .get("pageToken")
            .and_then(Value::as_str)
            .and_then(|token| token.parse::<usize>().ok())
            .unwrap_or(0);
        let page = configs
            .iter()
            .skip(offset)
            .take(page_size)
            .map(v1_push_config)
            .collect::<Vec<_>>();
        let next = offset + page.len();
        return json!({"configs":page,"nextPageToken":if next < configs.len() { next.to_string() } else { String::new() }});
    }
    v1_push_config(&result)
}

fn v1_push_config(config: &Value) -> Value {
    let mut converted = config
        .get("pushNotificationConfig")
        .cloned()
        .unwrap_or_else(|| config.clone());
    converted["taskId"] = config["taskId"].clone();
    converted
}

fn artifact_differences(previous: &Value, next: &Value) -> Vec<Value> {
    let old = previous.get("artifacts").and_then(Value::as_array).cloned().unwrap_or_default();
    let new = next.get("artifacts").and_then(Value::as_array).cloned().unwrap_or_default();
    new.iter()
        .enumerate()
        .filter_map(|(index, artifact)| {
            (old.get(index) != Some(artifact)).then(|| {
                json!({
                    "kind":"artifact-update","taskId":next["id"],"contextId":next["contextId"],
                    "artifact":artifact,"append":false,"lastChunk":index + 1 == new.len()
                })
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };

    use axum::{
        body::Body,
        http::{Request, StatusCode, header},
    };
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio::sync::watch;
    use tower::ServiceExt;
    use uuid::Uuid;

    use super::*;
    use super::super::scope::Principal;

    const ORG: &str = "org-1";

    fn project() -> Uuid {
        Uuid::new_v4()
    }

    fn scope(project_id: Uuid) -> ProjectScope {
        ProjectScope::new(ORG, project_id)
    }

    fn request(method: &str, uri: &str, project_id: Uuid, body: Option<Value>) -> Request<Body> {
        let body = body.map_or_else(Body::empty, |value| Body::from(value.to_string()));
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, "localhost:4111")
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .expect("request");
        request.extensions_mut().insert(Principal::new(
            ORG,
            "user-1",
            vec![project_id],
            Default::default(),
        ));
        request
            .extensions_mut()
            .insert(ProjectScope::new(ORG, project_id));
        request
    }

    async fn body_json(response: Response) -> Value {
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        serde_json::from_slice(&bytes).expect("json body")
    }

    async fn body_text(response: Response) -> String {
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        String::from_utf8(bytes.to_vec()).expect("utf8 body")
    }

    struct FakeAgent {
        project_id: Uuid,
        generate_result: Mutex<Option<Result<GenerateResult, PortError>>>,
        stream_chunks: Mutex<Vec<StreamChunk>>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeAgent {
        fn completing(project_id: Uuid, text: &str) -> Self {
            Self {
                project_id,
                generate_result: Mutex::new(Some(Ok(GenerateResult {
                    text: Some(text.to_owned()),
                    object: None,
                    metadata: None,
                    suspended: None,
                }))),
                stream_chunks: Mutex::new(vec![
                    StreamChunk::Text("Hello ".to_owned()),
                    StreamChunk::Text("from SSE".to_owned()),
                ]),
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl AgentPort for FakeAgent {
        fn info(
            &self,
            scope: ProjectScope,
            _principal_user_id: String,
            agent_id: String,
            _write: bool,
        ) -> BoxFuture<Result<AgentInfo, PortError>> {
            let known = agent_id == "test-agent" && scope.project_id() == self.project_id;
            let org = scope.org_id().to_owned();
            Box::pin(async move {
                if org != ORG || !known {
                    return Err(PortError::not_found(format!(
                        "Agent with id {agent_id} not found"
                    )));
                }
                Ok(AgentInfo {
                    id: agent_id,
                    instructions: "test instructions".to_owned(),
                    tools: vec![AgentTool {
                        id: "tool-1".to_owned(),
                        description: Some("a tool".to_owned()),
                    }],
                })
            })
        }

        fn generate(
            &self,
            _scope: ProjectScope,
            agent_id: String,
            _message: Value,
            task_id: String,
            _context_id: String,
            _resume: Option<ResumeRequest>,
        ) -> BoxFuture<Result<GenerateResult, PortError>> {
            self.calls
                .lock()
                .expect("calls")
                .push(format!("generate:{agent_id}:{task_id}"));
            let result = self
                .generate_result
                .lock()
                .expect("result")
                .take()
                .unwrap_or_else(|| {
                    Ok(GenerateResult {
                        text: Some("generated".to_owned()),
                        object: None,
                        metadata: None,
                        suspended: None,
                    })
                });
            Box::pin(async move { result })
        }

        fn stream(
            &self,
            _scope: ProjectScope,
            agent_id: String,
            _message: Value,
            task_id: String,
            _context_id: String,
            _resume: Option<ResumeRequest>,
        ) -> BoxFuture<
            Result<std::pin::Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, PortError>,
        > {
            self.calls
                .lock()
                .expect("calls")
                .push(format!("stream:{agent_id}:{task_id}"));
            let chunks = std::mem::take(&mut *self.stream_chunks.lock().expect("chunks"));
            Box::pin(async move { Ok(Box::pin(futures_util::stream::iter(chunks)) as _ ) })
        }
    }

    #[derive(Default)]
    struct FakeTasks {
        rows: Mutex<BTreeMap<(Uuid, String, String), TaskSnapshot>>,
        watchers: Mutex<BTreeMap<(Uuid, String, String), watch::Sender<Option<TaskSnapshot>>>>,
        conflict_once: Mutex<bool>,
    }

    impl FakeTasks {
        fn seed(&self, scope: ProjectScope, agent_id: &str, task: Value, version: u64) {
            let key = (scope.project_id(), agent_id.to_owned(), task["id"].as_str().unwrap_or_default().to_owned());
            self.rows.lock().expect("rows").insert(key, TaskSnapshot { task, version });
        }

        fn get(&self, scope: ProjectScope, agent_id: &str, task_id: &str) -> Option<TaskSnapshot> {
            self.rows
                .lock()
                .expect("rows")
                .get(&(scope.project_id(), agent_id.to_owned(), task_id.to_owned()))
                .cloned()
        }
    }

    impl TaskStore for FakeTasks {
        fn load(
            &self,
            scope: ProjectScope,
            agent_id: String,
            task_id: String,
        ) -> BoxFuture<Result<Option<TaskSnapshot>, PortError>> {
            let snapshot = self.get(scope, &agent_id, &task_id);
            Box::pin(async move { Ok(snapshot) })
        }

        fn save(
            &self,
            scope: ProjectScope,
            agent_id: String,
            task: Value,
            expected_version: Option<u64>,
            skip_if_canceled: bool,
        ) -> BoxFuture<Result<Result<TaskSnapshot, VersionConflict>, PortError>> {
            let task_id = task["id"].as_str().unwrap_or_default().to_owned();
            let key = (scope.project_id(), agent_id.clone(), task_id.clone());
            let mut rows = self.rows.lock().expect("rows");
            let current = rows.get(&key).cloned();
            if skip_if_canceled
                && current
                    .as_ref()
                    .is_some_and(|snapshot| state(&snapshot.task) == "canceled")
            {
                let snapshot = current.expect("current");
                drop(rows);
                return Box::pin(async move { Ok(Ok(snapshot)) });
            }
            if let Some(expected) = expected_version
                && current.as_ref().is_some_and(|snapshot| snapshot.version != expected)
            {
                let conflict = VersionConflict {
                    expected,
                    current: current.expect("current").version,
                };
                return Box::pin(async move { Ok(Err(conflict)) });
            }
            if *self.conflict_once.lock().expect("conflict") {
                *self.conflict_once.lock().expect("conflict") = false;
                let conflict = VersionConflict {
                    expected: expected_version.unwrap_or(0),
                    current: current.as_ref().map_or(0, |snapshot| snapshot.version),
                };
                return Box::pin(async move { Ok(Err(conflict)) });
            }
            let version = current.as_ref().map_or(1, |snapshot| snapshot.version + 1);
            let snapshot = TaskSnapshot {
                task: task.clone(),
                version,
            };
            rows.insert(key.clone(), snapshot.clone());
            drop(rows);
            if let Some(sender) = self
                .watchers
                .lock()
                .expect("watchers")
                .get(&key)
            {
                let _ = sender.send(Some(snapshot.clone()));
            }
            Box::pin(async move { Ok(Ok(snapshot)) })
        }

        fn list(
            &self,
            scope: ProjectScope,
            agent_id: String,
        ) -> BoxFuture<Result<Vec<TaskSnapshot>, PortError>> {
            let snapshots = self
                .rows
                .lock()
                .expect("rows")
                .iter()
                .filter(|((project, agent, _), _)| *project == scope.project_id() && *agent == agent_id)
                .map(|(_, snapshot)| snapshot.clone())
                .collect::<Vec<_>>();
            Box::pin(async move { Ok(snapshots) })
        }

        fn subscribe(
            &self,
            scope: ProjectScope,
            agent_id: String,
            task_id: String,
        ) -> BoxFuture<Result<watch::Receiver<Option<TaskSnapshot>>, PortError>> {
            let key = (scope.project_id(), agent_id.clone(), task_id.clone());
            let current = self.get(scope, &agent_id, &task_id);
            let (sender, receiver) = watch::channel(current);
            self.watchers
                .lock()
                .expect("watchers")
                .insert(key, sender);
            Box::pin(async move { Ok(receiver) })
        }

        fn cancel(
            &self,
            _scope: ProjectScope,
            _agent_id: String,
            _task_id: String,
        ) -> BoxFuture<Result<(), PortError>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[derive(Default)]
    struct FakePushConfigs {
        rows: Mutex<BTreeMap<(Uuid, String, String, String), Value>>,
    }

    impl PushConfigStore for FakePushConfigs {
        fn set(
            &self,
            scope: ProjectScope,
            agent_id: String,
            config: Value,
        ) -> BoxFuture<Result<Value, PortError>> {
            let task_id = config["taskId"].as_str().unwrap_or_default().to_owned();
            let config_id = config["pushNotificationConfig"]["id"]
                .as_str()
                .unwrap_or(&task_id)
                .to_owned();
            self.rows.lock().expect("rows").insert(
                (scope.project_id(), agent_id, task_id, config_id),
                config.clone(),
            );
            Box::pin(async move { Ok(config) })
        }

        fn get(
            &self,
            scope: ProjectScope,
            agent_id: String,
            task_id: String,
            config_id: String,
        ) -> BoxFuture<Result<Option<Value>, PortError>> {
            let config = self
                .rows
                .lock()
                .expect("rows")
                .get(&(scope.project_id(), agent_id, task_id, config_id))
                .cloned();
            Box::pin(async move { Ok(config) })
        }

        fn list(
            &self,
            scope: ProjectScope,
            agent_id: String,
            task_id: String,
        ) -> BoxFuture<Result<Vec<Value>, PortError>> {
            let configs = self
                .rows
                .lock()
                .expect("rows")
                .iter()
                .filter(|((project, agent, task, _), _)| {
                    *project == scope.project_id() && *agent == agent_id && *task == task_id
                })
                .map(|(_, config)| config.clone())
                .collect::<Vec<_>>();
            Box::pin(async move { Ok(configs) })
        }

        fn delete(
            &self,
            scope: ProjectScope,
            agent_id: String,
            task_id: String,
            config_id: String,
        ) -> BoxFuture<Result<(), PortError>> {
            self.rows
                .lock()
                .expect("rows")
                .remove(&(scope.project_id(), agent_id, task_id, config_id));
            Box::pin(async { Ok(()) })
        }
    }

    #[derive(Default)]
    struct RecordingPushSender {
        sent: Mutex<Vec<Value>>,
    }

    impl PushSender for RecordingPushSender {
        fn send(&self, _scope: ProjectScope, _agent_id: String, task: Value) -> BoxFuture<()> {
            self.sent.lock().expect("sent").push(task);
            Box::pin(async {})
        }
    }

    struct Fixture {
        app: Router,
        project_id: Uuid,
        agent: Arc<FakeAgent>,
        tasks: Arc<FakeTasks>,
        push: Arc<RecordingPushSender>,
    }

    fn fixture() -> Fixture {
        let project_id = project();
        let agent = Arc::new(FakeAgent::completing(project_id, "Hello from SSE"));
        let tasks = Arc::new(FakeTasks::default());
        let push = Arc::new(RecordingPushSender::default());
        let service = Service {
            agents: agent.clone(),
            tasks: tasks.clone(),
            push_configs: Arc::new(FakePushConfigs::default()),
            push_sender: push.clone(),
        };
        Fixture {
            app: router(service),
            project_id,
            agent,
            tasks,
            push,
        }
    }

    fn rpc(method: &str, params: Value) -> Value {
        json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
    }

    fn text_message(task_id: Option<&str>) -> Value {
        let mut message = json!({
            "messageId":"user-message-id",
            "kind":"message",
            "role":"user",
            "parts":[{"kind":"text","text":"Hello"}]
        });
        if let Some(task_id) = task_id {
            message["taskId"] = json!(task_id);
        }
        message
    }

    async fn call(app: Router, request: Request<Body>) -> Response {
        app.oneshot(request).await.expect("response")
    }

    #[tokio::test]
    async fn api_ma21_card_legacy_snapshot() {
        let fixture = fixture();
        let response = call(
            fixture.app,
            request(
                "GET",
                "/api/.well-known/test-agent/agent-card.json",
                fixture.project_id,
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::VARY).and_then(|value| value.to_str().ok()),
            Some("A2A-Version")
        );
        let body = body_json(response).await;
        assert_eq!(body["name"], "test-agent");
        assert_eq!(body["description"], "test instructions");
        assert_eq!(body["protocolVersion"], "0.3.0");
        assert_eq!(body["url"], "http://localhost:4111/api/a2a/test-agent");
        assert_eq!(body["capabilities"]["pushNotifications"], true);
        assert_eq!(body["capabilities"]["streaming"], true);
        assert_eq!(body["capabilities"]["stateTransitionHistory"], false);
        assert_eq!(body["defaultInputModes"], json!(["text/plain"]));
        assert_eq!(body["skills"][0]["id"], "tool-1");
        assert_eq!(body["skills"][0]["tags"], json!(["tool"]));
        assert_eq!(body["provider"]["organization"], "Mastra");
        assert_eq!(body["supportsAuthenticatedExtendedCard"], false);
    }

    #[tokio::test]
    async fn api_ma21_card_v1_supported_interfaces() {
        let fixture = fixture();
        let mut req = request(
            "GET",
            "/api/.well-known/test-agent/agent-card.json",
            fixture.project_id,
            None,
        );
        req.headers_mut().insert("a2a-version", HeaderValue::from_static("1.0"));
        let response = call(fixture.app, req).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert!(body.get("url").is_none());
        assert!(body.get("protocolVersion").is_none());
        assert_eq!(body["supportedInterfaces"].as_array().map(Vec::len), Some(2));
        assert_eq!(body["supportedInterfaces"][0]["protocolBinding"], "JSONRPC");
        assert_eq!(body["supportedInterfaces"][1]["protocolVersion"], "1.0");
        assert!(body["capabilities"].get("extendedAgentCard").is_some());
    }

    #[tokio::test]
    async fn api_ma21_card_unsupported_version_400_jsonrpc() {
        let fixture = fixture();
        let mut req = request(
            "GET",
            "/api/.well-known/test-agent/agent-card.json",
            fixture.project_id,
            None,
        );
        req.headers_mut().insert("a2a-version", HeaderValue::from_static("2.0"));
        let response = call(fixture.app, req).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = body_json(response).await;
        assert_eq!(body["jsonrpc"], "2.0");
        assert_eq!(body["id"], Value::Null);
        assert_eq!(body["error"]["code"], -32009);
        assert_eq!(body["error"]["message"], "Version not supported: 2.0");
        assert_eq!(body["error"]["data"]["version"], "2.0");
    }

    #[tokio::test]
    async fn api_ma21_card_unknown_agent_404_error_body() {
        let fixture = fixture();
        let response = call(
            fixture.app,
            request(
                "GET",
                "/api/.well-known/nope/agent-card.json",
                fixture.project_id,
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = body_json(response).await;
        assert_eq!(body["error"], "Agent with id nope not found");
    }

    #[tokio::test]
    async fn api_ma21_card_other_project_agent_404() {
        let fixture = fixture();
        let foreign = project();
        let response = call(
            fixture.app,
            request(
                "GET",
                "/api/.well-known/test-agent/agent-card.json",
                foreign,
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn api_ma21_a2a_unknown_agent_404() {
        let fixture = fixture();
        let response = call(
            fixture.app,
            request(
                "POST",
                "/api/a2a/missing",
                fixture.project_id,
                Some(rpc("tasks/get", json!({"id":"task-1"}))),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = body_json(response).await;
        assert_eq!(body["error"], "Agent with id missing not found");
    }

    #[tokio::test]
    async fn api_ma21_a2a_validation_table() {
        let fixture = fixture();
        let cases: Vec<(Value, i64)> = vec![
            (json!("not json"), -32700),
            (json!({"id":1,"method":"tasks/get"}), -32600),
            (json!({"jsonrpc":"2.0","id":1,"method":"nope","params":{}}), -32601),
            (json!({"jsonrpc":"2.0","id":1,"method":"tasks/get","params":{}}), -32602),
            (
                json!({"jsonrpc":"2.0","id":1,"method":"message/send","params":{"message":{"messageId":"m","role":"user","parts":[]}}}),
                -32602,
            ),
        ];
        for (envelope, code) in cases {
            let body = if envelope.is_string() {
                Body::from(envelope.as_str().unwrap_or_default().to_owned())
            } else {
                Body::from(envelope.to_string())
            };
            let mut req = request("POST", "/api/a2a/test-agent", fixture.project_id, None);
            *req.body_mut() = body;
            let response = call(fixture.app.clone(), req).await;
            assert_eq!(response.status(), StatusCode::OK, "envelope {envelope}");
            let body = body_json(response).await;
            assert_eq!(body["error"]["code"], code, "envelope {envelope}");
        }
    }

    #[tokio::test]
    async fn api_ma21_a2a_unsupported_version() {
        let fixture = fixture();
        let mut req = request(
            "POST",
            "/api/a2a/test-agent",
            fixture.project_id,
            Some(rpc("tasks/get", json!({"id":"missing-task"}))),
        );
        req.headers_mut().insert("a2a-version", HeaderValue::from_static("2.0"));
        let response = call(fixture.app, req).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["id"], 1);
        assert_eq!(body["error"]["code"], -32009);
        assert_eq!(body["error"]["data"]["version"], "2.0");
    }

    #[tokio::test]
    async fn api_ma21_a2a_get_missing_task_32001() {
        let fixture = fixture();
        let response = call(
            fixture.app,
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/get", json!({"id":"missing-task"}))),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], -32001);
        assert_eq!(body["error"]["message"], "Task not found: missing-task");
    }

    #[tokio::test]
    async fn api_ma21_a2a_send_completes_and_persists_task() {
        let fixture = fixture();
        let response = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc(
                    "message/send",
                    json!({"message":text_message(Some("task-send-1"))}).as_object().map(|object| {
                        let mut params = object.clone();
                        params
                    }).map(Value::Object).unwrap_or_else(|| json!({"message":text_message(Some("task-send-1"))})),
                )),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["result"]["kind"], "task");
        assert_eq!(body["result"]["id"], "task-send-1");
        assert_eq!(body["result"]["status"]["state"], "completed");
        assert_eq!(
            body["result"]["artifacts"][0]["parts"][0]["text"],
            "Hello from SSE"
        );
        let stored = fixture
            .tasks
            .get(scope(fixture.project_id), "test-agent", "task-send-1")
            .expect("stored task");
        assert_eq!(state(&stored.task), "completed");
        assert_eq!(fixture.push.sent.lock().expect("sent").len(), 1);
    }

    #[tokio::test]
    async fn api_ma21_a2a_send_creates_task_with_client_supplied_id() {
        let fixture = fixture();
        let response = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("message/send", json!({"message":text_message(Some("client-task-id"))}))),
            ),
        )
        .await;
        let body = body_json(response).await;
        assert_eq!(body["result"]["id"], "client-task-id");
        assert_eq!(body["result"]["status"]["state"], "completed");
        let stored = fixture
            .tasks
            .get(scope(fixture.project_id), "test-agent", "client-task-id")
            .expect("stored task");
        assert_eq!(state(&stored.task), "completed");
    }

    #[tokio::test]
    async fn api_ma21_a2a_send_agent_error_sets_failed_and_returns_32603() {
        let fixture = fixture();
        *fixture.agent.generate_result.lock().expect("result") = Some(Err(PortError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Agent failed!",
        )));
        let response = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("message/send", json!({"message":text_message(Some("task-fail-1"))}))),
            ),
        )
        .await;
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], -32603);
        assert!(body["error"]["message"].as_str().unwrap_or_default().contains("Agent failed!"));
        let stored = fixture
            .tasks
            .get(scope(fixture.project_id), "test-agent", "task-fail-1")
            .expect("stored task");
        assert_eq!(state(&stored.task), "failed");
        assert_eq!(
            stored.task["status"]["message"]["parts"][0]["text"],
            "Handler failed: Agent failed!"
        );
    }

    #[tokio::test]
    async fn api_ma21_a2a_send_nonblocking_returns_working() {
        let fixture = fixture();
        fixture.tasks.seed(
            scope(fixture.project_id),
            "test-agent",
            json!({
                "id":"task-working","contextId":"ctx-1","kind":"task",
                "status":{"state":"working","timestamp":now()},
                "history":[],"artifacts":[],"metadata":{}
            }),
            3,
        );
        let response = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc(
                    "message/send",
                    json!({
                        "message":text_message(Some("task-working")),
                        "configuration":{"blocking":false}
                    }),
                )),
            ),
        )
        .await;
        let body = body_json(response).await;
        assert_eq!(body["result"]["status"]["state"], "working");
        assert!(fixture.agent.calls.lock().expect("calls").is_empty());
    }

    #[tokio::test]
    async fn api_ma21_a2a_stream_event_order() {
        let fixture = fixture();
        let response = call(
            fixture.app,
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(json!({
                    "jsonrpc":"2.0","id":42,"method":"message/stream",
                    "params":{"message":text_message(None),"configuration":{"blocking":true}}
                })),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()),
            Some("text/event-stream")
        );
        let text = body_text(response).await;
        assert!(text.contains("\"id\":42"), "{text}");
        assert!(text.contains("\"kind\":\"task\""), "{text}");
        assert!(text.contains("\"kind\":\"artifact-update\""), "{text}");
        assert!(text.contains("Hello "), "{text}");
        assert!(text.contains("from SSE"), "{text}");
        assert!(text.contains("\"append\":true"), "{text}");
        assert!(text.contains("\"kind\":\"status-update\""), "{text}");
        assert!(text.contains("\"final\":true"), "{text}");
        let task_frame = text.find("\"kind\":\"task\"").expect("task frame");
        let artifact_frame = text.find("\"kind\":\"artifact-update\"").expect("artifact frame");
        let status_frame = text.find("\"kind\":\"status-update\"").expect("status frame");
        assert!(task_frame < artifact_frame && artifact_frame < status_frame, "{text}");
    }

    #[tokio::test]
    async fn api_ma21_a2a_stream_failure_ends_failed_status_update() {
        let fixture = fixture();
        *fixture.agent.stream_chunks.lock().expect("chunks") =
            vec![StreamChunk::Failed("boom".to_owned())];
        let response = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(json!({
                    "jsonrpc":"2.0","id":7,"method":"message/stream",
                    "params":{"message":text_message(Some("task-stream-fail"))}
                })),
            ),
        )
        .await;
        let text = body_text(response).await;
        assert!(text.contains("\"state\":\"failed\""), "{text}");
        assert!(text.contains("Handler failed: boom"), "{text}");
        assert!(text.contains("\"final\":true"), "{text}");
        let stored = fixture
            .tasks
            .get(scope(fixture.project_id), "test-agent", "task-stream-fail")
            .expect("stored task");
        assert_eq!(state(&stored.task), "failed");
    }

    #[tokio::test]
    async fn api_ma21_a2a_cancel_running_task() {
        let fixture = fixture();
        fixture.tasks.seed(
            scope(fixture.project_id),
            "test-agent",
            json!({
                "id":"task-cancel","contextId":"ctx-1","kind":"task",
                "status":{"state":"working","timestamp":now()},
                "history":[],"artifacts":[],"metadata":{}
            }),
            1,
        );
        let response = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/cancel", json!({"id":"task-cancel"}))),
            ),
        )
        .await;
        let body = body_json(response).await;
        assert_eq!(body["result"]["status"]["state"], "canceled");
        assert_eq!(
            body["result"]["status"]["message"]["parts"][0]["text"],
            "Task cancelled by request."
        );
        let stored = fixture
            .tasks
            .get(scope(fixture.project_id), "test-agent", "task-cancel")
            .expect("stored task");
        assert_eq!(state(&stored.task), "canceled");
    }

    #[tokio::test]
    async fn api_ma21_a2a_cancel_terminal_32002() {
        let fixture = fixture();
        fixture.tasks.seed(
            scope(fixture.project_id),
            "test-agent",
            json!({
                "id":"task-done","contextId":"ctx-1","kind":"task",
                "status":{"state":"completed","timestamp":now()},
                "history":[],"artifacts":[],"metadata":{}
            }),
            1,
        );
        let response = call(
            fixture.app,
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/cancel", json!({"id":"task-done"}))),
            ),
        )
        .await;
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], -32002);
        assert_eq!(body["error"]["message"], "Task not cancelable: task-done");
    }

    #[tokio::test]
    async fn api_ma21_a2a_cancel_concurrent_conflict_retries() {
        let fixture = fixture();
        fixture.tasks.seed(
            scope(fixture.project_id),
            "test-agent",
            json!({
                "id":"task-race","contextId":"ctx-1","kind":"task",
                "status":{"state":"working","timestamp":now()},
                "history":[],"artifacts":[],"metadata":{}
            }),
            1,
        );
        *fixture.tasks.conflict_once.lock().expect("conflict") = true;
        let response = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/cancel", json!({"id":"task-race"}))),
            ),
        )
        .await;
        let body = body_json(response).await;
        assert_eq!(body["result"]["status"]["state"], "canceled");
    }

    #[tokio::test]
    async fn api_ma21_a2a_resubscribe_terminal_32004() {
        let fixture = fixture();
        fixture.tasks.seed(
            scope(fixture.project_id),
            "test-agent",
            json!({
                "id":"task-terminal","contextId":"ctx-1","kind":"task",
                "status":{"state":"completed","timestamp":now()},
                "history":[],"artifacts":[],"metadata":{}
            }),
            1,
        );
        let response = call(
            fixture.app,
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/resubscribe", json!({"id":"task-terminal"}))),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], -32004);
        assert_eq!(
            body["error"]["message"],
            "Task task-terminal is in terminal state completed and cannot be subscribed to."
        );
    }

    #[tokio::test]
    async fn api_ma21_a2a_resubscribe_interrupted_sends_snapshot_then_ends() {
        let fixture = fixture();
        fixture.tasks.seed(
            scope(fixture.project_id),
            "test-agent",
            json!({
                "id":"task-waiting","contextId":"ctx-1","kind":"task",
                "status":{"state":"input-required","timestamp":now()},
                "history":[],"artifacts":[],"metadata":{}
            }),
            1,
        );
        let response = call(
            fixture.app,
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/resubscribe", json!({"id":"task-waiting"}))),
            ),
        )
        .await;
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok()),
            Some("text/event-stream")
        );
        let text = body_text(response).await;
        assert!(text.contains("\"id\":\"task-waiting\""), "{text}");
        assert!(text.contains("input-required"), "{text}");
        assert!(!text.contains("status-update"), "{text}");
    }

    #[tokio::test]
    async fn api_ma21_a2a_push_config_roundtrip() {
        let fixture = fixture();
        fixture.tasks.seed(
            scope(fixture.project_id),
            "test-agent",
            json!({
                "id":"task-push","contextId":"ctx-1","kind":"task",
                "status":{"state":"working","timestamp":now()},
                "history":[],"artifacts":[],"metadata":{}
            }),
            1,
        );
        let set = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc(
                    "tasks/pushNotificationConfig/set",
                    json!({
                        "taskId":"task-push",
                        "pushNotificationConfig":{"url":"https://example.com/hook","token":"secret"}
                    }),
                )),
            ),
        )
        .await;
        let body = body_json(set).await;
        assert_eq!(body["result"]["taskId"], "task-push");
        assert_eq!(body["result"]["pushNotificationConfig"]["id"], "task-push");
        assert_eq!(
            body["result"]["pushNotificationConfig"]["url"],
            "https://example.com/hook"
        );

        let get = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/pushNotificationConfig/get", json!({"id":"task-push"}))),
            ),
        )
        .await;
        let body = body_json(get).await;
        assert_eq!(body["result"]["pushNotificationConfig"]["token"], "secret");

        let list = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/pushNotificationConfig/list", json!({"id":"task-push"}))),
            ),
        )
        .await;
        let body = body_json(list).await;
        assert_eq!(body["result"].as_array().map(Vec::len), Some(1));

        let delete = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc(
                    "tasks/pushNotificationConfig/delete",
                    json!({"id":"task-push","pushNotificationConfigId":"task-push"}),
                )),
            ),
        )
        .await;
        let body = body_json(delete).await;
        assert_eq!(body["result"], Value::Null);

        let missing = call(
            fixture.app,
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/pushNotificationConfig/get", json!({"id":"task-push"}))),
            ),
        )
        .await;
        let body = body_json(missing).await;
        assert_eq!(body["error"]["code"], -32001);
        assert_eq!(
            body["error"]["message"],
            "Push notification config not found: task-push"
        );
    }

    #[tokio::test]
    async fn api_ma21_a2a_extended_card_unsupported() {
        let fixture = fixture();
        let response = call(
            fixture.app,
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("agent/getAuthenticatedExtendedCard", json!({}))),
            ),
        )
        .await;
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], -32004);
        assert_eq!(
            body["error"]["message"],
            "Unsupported operation: agent/getAuthenticatedExtendedCard"
        );
    }

    #[tokio::test]
    async fn api_ma21_a2a_v1_send_message_converts_result() {
        let fixture = fixture();
        let mut req = request(
            "POST",
            "/api/a2a/test-agent",
            fixture.project_id,
            Some(json!({
                "jsonrpc":"2.0","id":"v1-req","method":"SendMessage",
                "params":{"message":{
                    "messageId":"m1","role":"ROLE_USER",
                    "parts":[{"text":"Hello"}]
                }}
            })),
        );
        req.headers_mut().insert("a2a-version", HeaderValue::from_static("1.0"));
        let response = call(fixture.app.clone(), req).await;
        let body = body_json(response).await;
        assert_eq!(body["id"], "v1-req");
        assert_eq!(body["result"]["task"]["id"].is_string(), true);
        assert_eq!(
            body["result"]["task"]["status"]["state"],
            "TASK_STATE_COMPLETED"
        );
        assert!(body["result"]["task"].get("kind").is_none());
        let task_id = body["result"]["task"]["id"].as_str().unwrap_or_default().to_owned();
        assert!(!task_id.is_empty());
        let stored = fixture
            .tasks
            .get(scope(fixture.project_id), "test-agent", &task_id)
            .expect("stored task");
        assert_eq!(state(&stored.task), "completed");
    }

    #[tokio::test]
    async fn api_ma21_a2a_v1_method_without_version_32601() {
        let fixture = fixture();
        let response = call(
            fixture.app,
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(json!({
                    "jsonrpc":"2.0","id":1,"method":"SendMessage",
                    "params":{"message":text_message(None)}
                })),
            ),
        )
        .await;
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], -32601);
        assert_eq!(body["error"]["message"], "Method not found: SendMessage");
    }

    #[tokio::test]
    async fn api_ma21_a2a_tasks_list_v1_only_and_paginates() {
        let fixture = fixture();
        let denied = call(
            fixture.app.clone(),
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/list", json!({}))),
            ),
        )
        .await;
        let body = body_json(denied).await;
        assert_eq!(body["error"]["code"], -32601);

        for index in 0..3 {
            fixture.tasks.seed(
                scope(fixture.project_id),
                "test-agent",
                json!({
                    "id":format!("task-list-{index}"),"contextId":"ctx-list","kind":"task",
                    "status":{"state":"completed","timestamp":now()},
                    "history":[],"artifacts":[{"artifactId":"a","name":"response.txt","parts":[{"kind":"text","text":"x"}]}],
                    "metadata":{}
                }),
                1,
            );
        }
        let mut req = request(
            "POST",
            "/api/a2a/test-agent",
            fixture.project_id,
            Some(json!({
                "jsonrpc":"2.0","id":1,"method":"ListTasks",
                "params":{"pageSize":2,"contextId":"ctx-list"}
            })),
        );
        req.headers_mut().insert("a2a-version", HeaderValue::from_static("1.0"));
        let response = call(fixture.app.clone(), req).await;
        let body = body_json(response).await;
        assert_eq!(body["result"]["pageSize"], 2);
        assert_eq!(body["result"]["totalSize"], 3);
        assert_eq!(body["result"]["tasks"].as_array().map(Vec::len), Some(2));
        assert_eq!(body["result"]["nextPageToken"], "2");
        assert!(body["result"]["tasks"][0].get("artifacts").is_none());

        let mut req = request(
            "POST",
            "/api/a2a/test-agent",
            fixture.project_id,
            Some(json!({
                "jsonrpc":"2.0","id":1,"method":"ListTasks",
                "params":{"pageSize":2,"pageToken":"2","includeArtifacts":true}
            })),
        );
        req.headers_mut().insert("a2a-version", HeaderValue::from_static("1.0"));
        let response = call(fixture.app, req).await;
        let body = body_json(response).await;
        assert_eq!(body["result"]["tasks"].as_array().map(Vec::len), Some(1));
        assert_eq!(body["result"]["nextPageToken"], "");
        assert!(body["result"]["tasks"][0].get("artifacts").is_some());
    }

    #[tokio::test]
    async fn api_ma21_a2a_tasks_are_project_isolated() {
        let fixture = fixture();
        let foreign = project();
        fixture.tasks.seed(
            scope(foreign),
            "test-agent",
            json!({
                "id":"task-foreign","contextId":"ctx-1","kind":"task",
                "status":{"state":"working","timestamp":now()},
                "history":[],"artifacts":[],"metadata":{}
            }),
            1,
        );
        let response = call(
            fixture.app,
            request(
                "POST",
                "/api/a2a/test-agent",
                fixture.project_id,
                Some(rpc("tasks/get", json!({"id":"task-foreign"}))),
            ),
        )
        .await;
        let body = body_json(response).await;
        assert_eq!(body["error"]["code"], -32001);
    }
}
