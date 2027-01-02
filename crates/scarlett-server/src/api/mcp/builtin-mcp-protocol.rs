use super::super::{add_cors, native_json};
use super::catalogue::Catalogue;
use super::project::{Scope, ScopeError};
use super::{Server, modern, resources, tasks::Tasks};
use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
pub(super) const BODY_LIMIT: usize = 1_048_576;
const BATCH_LIMIT: usize = 64;
const LEGACY_REVISIONS: [&str; 5] = [
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];

pub(super) fn versions() -> impl Iterator<Item = &'static str> {
    std::iter::once(modern::REVISION).chain(LEGACY_REVISIONS)
}

#[derive(Debug)]
pub(super) struct RpcError {
    pub(super) code: i64,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    pub(super) fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub(super) fn data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
}

impl From<(i64, String)> for RpcError {
    fn from((code, message): (i64, String)) -> Self {
        Self::new(code, message)
    }
}

pub(super) struct Context<'a> {
    pub(super) server: &'a Server,
    pub(super) catalogue: Catalogue,
    scope: Result<Scope, ScopeError>,
    scope_verified: bool,
}

impl<'a> Context<'a> {
    pub(super) fn new(server: &'a Server, request: &Request) -> Self {
        Self {
            server,
            catalogue: Catalogue::new(server, request),
            scope: Scope::requested(request),
            scope_verified: false,
        }
    }

    pub(super) fn verified(server: &'a Server, catalogue: Catalogue, scope: Scope) -> Self {
        Self { server, catalogue, scope: Ok(scope), scope_verified: true }
    }

    pub(super) async fn scope(&self) -> Result<Scope, RpcError> {
        self.optional_scope()
            .await?
            .ok_or_else(|| ScopeError::NoProject.rpc())
    }

    pub(super) async fn optional_scope(&self) -> Result<Option<Scope>, RpcError> {
        match &self.scope {
            Ok(scope) if self.scope_verified => Ok(Some(scope.clone())),
            Ok(scope) => scope
                .clone()
                .verify()
                .await
                .map(Some)
                .map_err(|error| error.rpc()),
            Err(ScopeError::NoProject) => Ok(None),
            Err(error) => Err(error.rpc()),
        }
    }

    pub(super) fn tasks(&self, scope: &Scope) -> Tasks {
        Tasks {
            principal: scope.identity(),
            scope: scope.clone(),
            invoker: self.catalogue.invoker(),
        }
    }
}

pub(super) async fn handle_post(request: Request, context: &Context<'_>) -> Response {
    let headers = request.headers().clone();
    if !accepts_json(&headers) {
        return error_response(
            StatusCode::NOT_ACCEPTABLE,
            "Accept must include application/json",
            &headers,
        );
    }
    if !json_content_type(&headers) {
        return error_response(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type must be application/json",
            &headers,
        );
    }
    let bytes = match to_bytes(request.into_body(), BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body too large",
                &headers,
            );
        }
    };
    let value = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) => value,
        Err(_) => {
            return json_rpc_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                -32700,
                "Parse error",
                &headers,
            );
        }
    };
    if let Some(items) = value.as_array() {
        if items.is_empty() || items.len() > BATCH_LIMIT {
            return json_rpc_error(
                StatusCode::BAD_REQUEST,
                Value::Null,
                -32600,
                "Invalid Request",
                &headers,
            );
        }
        if modern::batch_is_modern(&headers, items) {
            return modern::batch_rejection(&headers);
        }
        let mut replies = Vec::with_capacity(items.len());
        for item in items {
            if let Some(reply) = dispatch_message(item, context, &LEGACY_REVISIONS).await {
                replies.push(reply);
            }
        }
        return if replies.is_empty() {
            accepted(&headers)
        } else {
            native_json(StatusCode::OK, Value::Array(replies), &headers)
        };
    }
    if let Some(response) = modern::respond(&headers, &value, context).await {
        return response;
    }
    match dispatch_message(&value, context, &LEGACY_REVISIONS).await {
        Some(reply) => native_json(StatusCode::OK, reply, &headers),
        None => accepted(&headers),
    }
}

pub(super) async fn dispatch_message(
    message: &Value,
    context: &Context<'_>,
    revisions: &[&str],
) -> Option<Value> {
    let Some(object) = message.as_object() else {
        return Some(invalid_request(Value::Null));
    };
    let id = object.get("id");
    let method = object.get("method").and_then(Value::as_str);
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || method.is_none()
        || id.is_some_and(|value| !(value.is_string() || value.is_number()))
    {
        return Some(invalid_request(id.cloned().unwrap_or(Value::Null)));
    }
    let Some(id) = id else {
        return method
            .filter(|method| method.starts_with("notifications/"))
            .map_or_else(|| Some(invalid_request(Value::Null)), |_| None);
    };
    let id = id.clone();
    let params = match object.get("params") {
        None => None,
        Some(Value::Object(params)) => Some(params),
        Some(_) => return Some(invalid_request(id)),
    };
    let result = match method.unwrap_or_default() {
        "initialize" => initialize(params, revisions).map_err(RpcError::from),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(context.catalogue.tools()),
        "tools/call" => match context.optional_scope().await {
            Ok(_) => context.catalogue.call(params).await.map_err(RpcError::from),
            Err(error) => Err(error),
        },
        "resources/list" => resources::rpc_list(context).await,
        "resources/read" => resources::rpc_read(context, params).await,
        _ => Err(RpcError::new(-32601, "Method not found")),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
        Err(error) => rpc_error(id, error),
    })
}

fn initialize(
    params: Option<&serde_json::Map<String, Value>>,
    revisions: &[&str],
) -> Result<Value, (i64, String)> {
    let params = params.ok_or_else(|| (-32602, "Invalid params".to_owned()))?;
    let version = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .ok_or_else(|| (-32602, "Invalid params".to_owned()))?;
    let Some((latest, _)) = revisions.split_first() else {
        return Err((-32603, "No supported protocol revision".to_owned()));
    };
    let version = if revisions.contains(&version) { version } else { *latest };
    if !params.get("clientInfo").is_some_and(Value::is_object)
        || !params.get("capabilities").is_some_and(Value::is_object)
    {
        return Err((-32602, "Invalid params".to_owned()));
    }
    Ok(json!({
        "protocolVersion":version,
        "capabilities":{
            "tools":{"listChanged":false},
            "resources":{"listChanged":false,"subscribe":false}
        },
        "serverInfo":{"name":"Scarlett","version":env!("CARGO_PKG_VERSION")}
    }))
}
fn accepts_json(headers: &HeaderMap) -> bool {
    headers.get(header::ACCEPT).is_none_or(|value| {
        value.to_str().ok().is_some_and(|accept| {
            accept.split(',').any(|entry| {
                let media = entry.split(';').next().unwrap_or_default().trim();
                media == "application/json" || media == "*/*"
            })
        })
    })
}

pub(super) fn json_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))
        })
}

pub(super) fn method_not_allowed(headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::METHOD_NOT_ALLOWED, "Method not allowed").into_response();
    response.headers_mut().insert(
        header::ALLOW,
        axum::http::HeaderValue::from_static("POST, OPTIONS"),
    );
    add_cors(headers, response.headers_mut());
    response
}

fn accepted(headers: &HeaderMap) -> Response {
    let mut response = StatusCode::ACCEPTED.into_response();
    add_cors(headers, response.headers_mut());
    response
}

fn error_response(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message}), headers)
}
fn json_rpc_error(
    status: StatusCode,
    id: Value,
    code: i64,
    message: &str,
    headers: &HeaderMap,
) -> Response {
    native_json(status, rpc_error(id, RpcError::new(code, message)), headers)
}

fn invalid_request(id: Value) -> Value {
    rpc_error(id, RpcError::new(-32600, "Invalid Request"))
}

pub(super) fn rpc_error(id: Value, error: RpcError) -> Value {
    let mut body = json!({"code":error.code,"message":error.message});
    if let Some(data) = error.data {
        body["data"] = data;
    }
    json!({"jsonrpc":"2.0","id":id,"error":body})
}
