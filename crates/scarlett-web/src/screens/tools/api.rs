use std::{fmt, future::Future, pin::Pin, sync::Arc};

use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct ClientError {
    pub status: Option<u16>,
    pub message: String,
    pub body: Option<Value>,
}

impl ClientError {
    pub fn new(status: Option<u16>, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            body: None,
        }
    }

    fn with_body(status: u16, body: Value) -> Self {
        let message = ["message", "error", "reason"]
            .into_iter()
            .find_map(|key| body.get(key)?.as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("HTTP error! status: {status} - {body}"));
        Self {
            status: Some(status),
            message,
            body: Some(body),
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RequestSpec {
    pub method: &'static str,
    pub url: String,
    pub body: Option<Value>,
    pub project_id: Option<String>,
}

impl RequestSpec {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: "GET",
            url: url.into(),
            body: None,
            project_id: None,
        }
    }

    pub fn json(method: &'static str, url: impl Into<String>, body: Value) -> Self {
        Self {
            method,
            url: url.into(),
            body: Some(body),
            project_id: None,
        }
    }

    pub fn delete(url: impl Into<String>) -> Self {
        Self {
            method: "DELETE",
            url: url.into(),
            body: None,
            project_id: None,
        }
    }
}

pub type TransportFuture = Pin<Box<dyn Future<Output = Result<Value, ClientError>>>>;

pub trait Transport: Send + Sync {
    fn execute(&self, request: RequestSpec) -> TransportFuture;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HttpTransport;

impl Transport for HttpTransport {
    fn execute(&self, request: RequestSpec) -> TransportFuture {
        Box::pin(execute_http(request))
    }
}

#[derive(Clone)]
pub struct StudioClient {
    transport: Arc<dyn Transport>,
    project_id: Option<String>,
}

impl StudioClient {
    pub fn new(transport: Arc<dyn Transport>) -> Self {
        Self {
            transport,
            project_id: None,
        }
    }

    pub fn http() -> Self {
        Self::new(Arc::new(HttpTransport))
    }

    pub fn with_project_id(mut self, project_id: impl Into<String>) -> Self {
        self.project_id = Some(project_id.into());
        self
    }

    pub fn project_id(&self) -> Option<&str> {
        self.project_id.as_deref()
    }

    pub async fn execute(&self, mut request: RequestSpec) -> Result<Value, ClientError> {
        request.project_id = Some(self.required_project_id()?.to_owned());
        self.transport.execute(request).await
    }

    pub fn required_project_id(&self) -> Result<&str, ClientError> {
        self.project_id
            .as_deref()
            .filter(|project_id| !project_id.trim().is_empty())
            .ok_or_else(|| {
                ClientError::new(
                    Some(400),
                    "X-Scarlett-Project is required for project-scoped requests",
                )
            })
    }

    pub async fn get(&self, url: String) -> Result<Value, ClientError> {
        self.execute(RequestSpec::get(url)).await
    }

    pub async fn list_tools(&self) -> Result<Vec<Value>, ClientError> {
        Ok(collection(&self.get(TOOLS.into()).await?, "tools"))
    }

    pub async fn tool(&self, id: &str) -> Result<Option<Value>, ClientError> {
        optional(self.get(format!("{TOOLS}/{}", encode(id))).await)
    }

    pub async fn agents(&self) -> Result<Vec<Value>, ClientError> {
        Ok(collection(&self.get(AGENTS.into()).await?, "agents"))
    }

    pub async fn execute_tool(
        &self,
        id: &str,
        run_id: &str,
        data: Value,
        request_context: Value,
    ) -> Result<Value, ClientError> {
        self.execute(RequestSpec::json(
            "POST",
            format!("{TOOLS}/{}/execute?runId={}", encode(id), encode(run_id)),
            json!({"data": data, "requestContext": request_context}),
        ))
        .await
    }

    pub async fn list_processors(&self) -> Result<Vec<Value>, ClientError> {
        Ok(collection(
            &self.get(PROCESSORS.into()).await?,
            "processors",
        ))
    }

    pub async fn processor(&self, id: &str) -> Result<Option<Value>, ClientError> {
        optional(self.get(format!("{PROCESSORS}/{}", encode(id))).await)
    }

    pub async fn execute_processor(
        &self,
        id: &str,
        input: ProcessorExecution,
    ) -> Result<Value, ClientError> {
        let body = serde_json::to_value(input).map_err(json_error)?;
        self.execute(RequestSpec::json(
            "POST",
            format!("{PROCESSORS}/{}/execute", encode(id)),
            body,
        ))
        .await
    }

    pub async fn builtin_mcp(&self) -> Result<Value, ClientError> {
        self.get(BUILTIN_MCP.into()).await
    }

    pub async fn list_mcp_servers(&self) -> Result<Vec<Value>, ClientError> {
        Ok(collection(&self.get(MCP_SERVERS.into()).await?, "servers"))
    }

    pub async fn mcp_server(&self, id: &str) -> Result<Option<Value>, ClientError> {
        optional(self.get(format!("{MCP_SERVERS}/{}", encode(id))).await)
    }

    pub async fn mcp_tools(&self, server_id: &str) -> Result<Vec<Value>, ClientError> {
        Ok(array(
            &self.get(format!("{}/tools", mcp_path(server_id))).await?,
            "tools",
        ))
    }

    pub async fn mcp_tool(
        &self,
        server_id: &str,
        tool_id: &str,
    ) -> Result<Option<Value>, ClientError> {
        optional(
            self.get(format!("{}/tools/{}", mcp_path(server_id), encode(tool_id)))
                .await,
        )
    }

    pub async fn execute_mcp_tool(
        &self,
        server_id: &str,
        tool_id: &str,
        input: McpToolExecution,
    ) -> Result<Value, ClientError> {
        let body = serde_json::to_value(input).map_err(json_error)?;
        let response = self
            .execute(RequestSpec::json(
                "POST",
                format!("{}/tools/{}/execute", mcp_path(server_id), encode(tool_id)),
                body,
            ))
            .await?;
        Ok(match response {
            Value::Object(mut object) => match object.remove("result") {
                Some(result) => result,
                None => Value::Object(object),
            },
            value => value,
        })
    }

    pub async fn mcp_task_surfaces(&self, server_id: &str) -> Result<Vec<Value>, ClientError> {
        Ok(array(
            &self.get(format!("{}/tasks", mcp_path(server_id))).await?,
            "surfaces",
        ))
    }

    pub async fn mcp_events(&self, server_id: &str) -> Result<Value, ClientError> {
        self.get(format!("{}/events", mcp_path(server_id))).await
    }

    pub async fn poll_mcp_event(
        &self,
        server_id: &str,
        name: &str,
        arguments: Value,
        cursor: Option<&str>,
    ) -> Result<Value, ClientError> {
        self.execute(RequestSpec::json(
            "POST",
            format!("{}/events/{}/poll", mcp_path(server_id), encode(name)),
            json!({"arguments": arguments, "cursor": cursor}),
        ))
        .await
    }

    pub async fn emit_mcp_event(
        &self,
        server_id: &str,
        name: &str,
        data: Value,
    ) -> Result<Value, ClientError> {
        self.execute(RequestSpec::json(
            "POST",
            format!("{}/events/{}/emit", mcp_path(server_id), encode(name)),
            json!({"data": data}),
        ))
        .await
    }

    pub async fn mcp_tasks(
        &self,
        server_id: &str,
        filters: TaskFilters,
    ) -> Result<Value, ClientError> {
        self.get(tasks_url(server_id, filters)).await
    }

    pub async fn mcp_task(
        &self,
        server_id: &str,
        task_key: &str,
    ) -> Result<Option<Value>, ClientError> {
        let value = self
            .mcp_tasks(
                server_id,
                TaskFilters {
                    key: Some(task_key.to_owned()),
                    limit: Some(1),
                    ..Default::default()
                },
            )
            .await?;
        Ok(array(&value, "tasks").into_iter().next())
    }

    pub async fn find_mcp_task(
        &self,
        server_id: &str,
        task_id: &str,
    ) -> Result<Option<Value>, ClientError> {
        match self
            .execute(RequestSpec::json(
                "POST",
                format!("{}/tasks/find", mcp_path(server_id)),
                json!({"taskId": task_id}),
            ))
            .await
        {
            Ok(value) => Ok(value.get("task").cloned()),
            Err(error) if error.status == Some(404) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn cancel_mcp_task(
        &self,
        server_id: &str,
        task_key: &str,
    ) -> Result<Value, ClientError> {
        self.execute(RequestSpec::json(
            "POST",
            format!("{}/tasks/{}/cancel", mcp_path(server_id), encode(task_key)),
            json!({}),
        ))
        .await
    }

    pub async fn answer_mcp_task(
        &self,
        server_id: &str,
        task_key: &str,
        responses: Value,
    ) -> Result<Value, ClientError> {
        self.execute(RequestSpec::json(
            "POST",
            format!("{}/tasks/{}/input", mcp_path(server_id), encode(task_key)),
            json!({"inputResponses": responses}),
        ))
        .await
    }

    pub fn event_stream_url(&self, server_id: &str, name: &str) -> String {
        format!("{}/events/{}/stream", mcp_path(server_id), encode(name))
    }

    pub fn event_request_body(arguments: Value, cursor: Option<&str>) -> Value {
        json!({"arguments": arguments, "cursor": cursor})
    }

    pub async fn tool_providers(&self) -> Result<Vec<Value>, ClientError> {
        Ok(array(
            &self.get("/api/tool-providers".into()).await?,
            "providers",
        ))
    }

    pub async fn toolkits(&self, provider: &str) -> Result<Vec<Value>, ClientError> {
        let value = self
            .get(format!("/api/tool-providers/{}/toolkits", encode(provider)))
            .await?;
        Ok(collection(&value, "data"))
    }

    pub async fn connections(
        &self,
        provider: &str,
        toolkit: &str,
    ) -> Result<Vec<Value>, ClientError> {
        let value = self
            .get(format!(
                "/api/tool-providers/{}/connections?toolkit={}",
                encode(provider),
                encode(toolkit)
            ))
            .await?;
        let entries = value
            .get("items")
            .or_else(|| value.get("data"))
            .unwrap_or(&value);
        Ok(entries.as_array().cloned().unwrap_or_default())
    }

    pub async fn authorize(
        &self,
        provider: &str,
        input: AuthorizeInput,
    ) -> Result<Value, ClientError> {
        let body = serde_json::to_value(input).map_err(json_error)?;
        self.execute(RequestSpec::json(
            "POST",
            format!("/api/tool-providers/{}/authorize", encode(provider)),
            body,
        ))
        .await
    }

    pub async fn auth_status(&self, provider: &str, auth_id: &str) -> Result<Value, ClientError> {
        self.get(format!(
            "/api/tool-providers/{}/auth-status/{}",
            encode(provider),
            encode(auth_id)
        ))
        .await
    }

    pub async fn disconnect(
        &self,
        provider: &str,
        connection_id: &str,
        force: bool,
    ) -> Result<Value, ClientError> {
        self.execute(RequestSpec::delete(disconnect_url(
            provider,
            connection_id,
            force,
        )))
        .await
    }
}

pub const TOOLS: &str = "/api/tools";
pub const AGENTS: &str = "/api/agents";
pub const PROCESSORS: &str = "/api/processors";
pub const BUILTIN_MCP: &str = "/api/mcp/builtin";
pub const MCP_SERVERS: &str = "/api/mcp/v0/servers";

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessorExecution {
    pub phase: String,
    pub messages: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_context: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthorizeInput {
    pub toolkit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolExecution {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume_data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suspend_payload: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskFilters {
    pub key: Option<String>,
    pub status: Option<String>,
    pub surface: Option<String>,
    pub client: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

pub fn collection(value: &Value, key: &str) -> Vec<Value> {
    let entries = value.get(key).unwrap_or(value);
    if let Some(items) = entries.as_array() {
        return items.clone();
    }
    entries
        .as_object()
        .map(|object| {
            object
                .iter()
                .map(|(id, item)| {
                    let mut item = item.clone();
                    if item.is_object() && item.get("id").is_none() {
                        item["id"] = Value::String(id.clone());
                    }
                    item
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn array(value: &Value, key: &str) -> Vec<Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

pub fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub fn display_name(value: &Value) -> &str {
    ["name", "title", "displayName", "label", "id"]
        .into_iter()
        .find_map(|key| value.get(key).and_then(Value::as_str))
        .unwrap_or("Unnamed")
}

pub fn toolkit_slug(value: &Value) -> &str {
    let slug = text(value, "slug");
    if slug.is_empty() {
        text(value, "id")
    } else {
        slug
    }
}

pub fn connection_id(value: &Value) -> &str {
    let id = text(value, "connectionId");
    if id.is_empty() { text(value, "id") } else { id }
}

pub fn connection_label(value: &Value) -> &str {
    let label = text(value, "label").trim();
    if label.is_empty() {
        connection_id(value)
    } else {
        label
    }
}

fn disconnect_url(provider: &str, connection_id: &str, force: bool) -> String {
    let url = format!(
        "/api/tool-providers/{}/connections/{}",
        encode(provider),
        encode(connection_id)
    );
    if force {
        format!("{url}?force=true")
    } else {
        url
    }
}

const ENCODE_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'_')
    .remove(b'-')
    .remove(b'.')
    .remove(b'~');

pub fn encode(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, ENCODE_SET).to_string()
}

pub fn server_version(server: &Value) -> &str {
    server
        .get("version_detail")
        .and_then(|detail| detail.get("version"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

pub fn mcp_path(server_id: &str) -> String {
    format!("/api/mcp/{}", encode(server_id))
}

pub fn tasks_url(server_id: &str, filters: TaskFilters) -> String {
    let mut query = Vec::new();
    for (key, value) in [
        ("key", filters.key),
        ("status", filters.status),
        ("surface", filters.surface),
        ("client", filters.client),
        ("cursor", filters.cursor),
    ] {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            query.push(format!("{key}={}", encode(&value)));
        }
    }
    if let Some(limit) = filters.limit {
        query.push(format!("limit={limit}"));
    }
    let suffix = if query.is_empty() {
        String::new()
    } else {
        format!("?{}", query.join("&"))
    };
    format!("{}/tasks{suffix}", mcp_path(server_id))
}

fn optional(result: Result<Value, ClientError>) -> Result<Option<Value>, ClientError> {
    match result {
        Ok(Value::Null) => Ok(None),
        Ok(value) => Ok(Some(value)),
        Err(error) if error.status == Some(404) => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn decode_body(status: u16, body: &str) -> Result<Value, ClientError> {
    if !(200..300).contains(&status) {
        let value = serde_json::from_str(body).unwrap_or(Value::Null);
        return Err(if value.is_object() {
            ClientError::with_body(status, value)
        } else {
            ClientError::new(Some(status), error_message(body, status))
        });
    }
    if body.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(body).map_err(|error| {
        ClientError::new(
            Some(status),
            format!("The server returned an invalid response: {error}"),
        )
    })
}

fn json_error(error: serde_json::Error) -> ClientError {
    ClientError::new(None, error.to_string())
}

async fn execute_http(request: RequestSpec) -> Result<Value, ClientError> {
    use gloo_net::http::{Method, RequestBuilder};
    let project_id = request
        .project_id
        .as_deref()
        .filter(|project_id| !project_id.trim().is_empty())
        .ok_or_else(|| {
            ClientError::new(
                Some(400),
                "X-Scarlett-Project is required for project-scoped requests",
            )
        })?;
    let method = Method::from_bytes(request.method.as_bytes())
        .map_err(|error| ClientError::new(None, error.to_string()))?;
    let builder = RequestBuilder::new(&request.url)
        .method(method)
        .header("accept", "application/json")
        .header("X-Scarlett-Project", project_id);
    let builder = match request.body {
        Some(body) => builder.json(&body),
        None => builder.body(wasm_bindgen::JsValue::NULL),
    }
    .map_err(|error| ClientError::new(None, error.to_string()))?;
    let response = builder
        .send()
        .await
        .map_err(|error| ClientError::new(None, error.to_string()))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|error| ClientError::new(Some(status), error.to_string()))?;
    decode_body(status, &body)
}

fn error_message(body: &str, status: u16) -> String {
    let value = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    ["message", "error", "reason"]
        .into_iter()
        .find_map(|key| value.get(key)?.as_str())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("HTTP error! status: {status} - {body}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_maps_receive_their_ids() {
        let tools = collection(&json!({"weather": {"title": "Weather"}}), "tools");
        assert_eq!(text(&tools[0], "id"), "weather");
        assert_eq!(text(&tools[0], "title"), "Weather");
    }

    #[test]
    fn task_filters_are_encoded_and_limit_is_bounded_by_the_caller() {
        let url = tasks_url(
            "server/a",
            TaskFilters {
                key: Some("task/key".into()),
                status: Some("input_required".into()),
                surface: Some("tool one".into()),
                client: None,
                cursor: Some("next/1".into()),
                limit: Some(50),
            },
        );
        assert_eq!(
            url,
            "/api/mcp/server%2Fa/tasks?key=task%2Fkey&status=input_required&surface=tool%20one&cursor=next%2F1&limit=50"
        );
    }

    #[test]
    fn execute_requests_keep_upstream_field_names() {
        let execution = ProcessorExecution {
            phase: "inputStep".into(),
            messages: vec![json!({"id": "m1", "role": "user", "content": "hello"})],
            agent_id: Some("agent 1".into()),
            request_context: Some(json!({"tenant": "one"})),
            config: Some(json!({"patterns": ["example"]})),
        };
        assert_eq!(
            serde_json::to_value(execution).ok(),
            Some(json!({
                "phase": "inputStep",
                "messages": [{"id": "m1", "role": "user", "content": "hello"}],
                "agentId": "agent 1",
                "requestContext": {"tenant": "one"},
                "config": {"patterns": ["example"]}
            }))
        );
        let tool = McpToolExecution {
            data: Some(json!({"x": 1})),
            resume_data: None,
            suspend_payload: None,
        };
        assert_eq!(
            serde_json::to_value(tool).ok(),
            Some(json!({"data": {"x": 1}}))
        );
    }

    #[test]
    fn http_errors_include_the_status_and_body() {
        assert_eq!(
            error_message("denied", 403),
            "HTTP error! status: 403 - denied"
        );
        assert_eq!(
            error_message("{\"error\":\"Editor is not configured\"}", 503),
            "Editor is not configured"
        );
    }

    #[test]
    fn optional_details_distinguish_null_from_an_object() {
        assert_eq!(optional(Ok(Value::Null)).ok(), Some(None));
        assert_eq!(
            optional(Ok(json!({"id": "one"}))).ok(),
            Some(Some(json!({"id": "one"})))
        );
        assert_eq!(
            optional(Err(ClientError::new(Some(404), "missing"))).ok(),
            Some(None)
        );
        assert!(optional(Err(ClientError::new(Some(403), "denied"))).is_err());
    }

    #[test]
    fn response_bodies_are_decoded_once() {
        assert_eq!(decode_body(200, "").ok(), Some(Value::Null));
        assert_eq!(decode_body(204, " ").ok(), Some(Value::Null));
        assert_eq!(decode_body(200, "{\"id\":1}").ok(), Some(json!({"id": 1})));
        assert!(decode_body(200, "not json").is_err());
        let error = decode_body(403, "{\"error\":\"denied\"}").unwrap_err();
        assert_eq!(error.status, Some(403));
        assert_eq!(error.to_string(), "denied");
        assert_eq!(error.body, Some(json!({"error": "denied"})));
        assert!(
            decode_body(500, "<html>broken</html>")
                .unwrap_err()
                .to_string()
                .contains("500")
        );
    }

    struct RecordingTransport {
        request: std::sync::Mutex<Option<RequestSpec>>,
    }

    impl Transport for RecordingTransport {
        fn execute(&self, request: RequestSpec) -> TransportFuture {
            *self.request.lock().unwrap() = Some(request);
            Box::pin(async { Ok(json!({"tools": []})) })
        }
    }

    #[derive(Default)]
    struct SequenceTransport {
        requests: std::sync::Mutex<Vec<RequestSpec>>,
    }

    impl Transport for SequenceTransport {
        fn execute(&self, request: RequestSpec) -> TransportFuture {
            let mut requests = self.requests.lock().unwrap();
            requests.push(request);
            let response = if requests.len() == 1 {
                json!({"data": [{"slug": "gmail", "name": "Gmail"}]})
            } else {
                json!({"items": [{"connectionId": "connection-1", "label": "Personal Gmail", "status": "ACTIVE"}]})
            };
            Box::pin(async move { Ok(response) })
        }
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        use std::task::{Context, Poll, Waker};
        let mut context = Context::from_waker(Waker::noop());
        let mut future = Box::pin(future);
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(output) => return output,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    #[test]
    fn project_is_required_without_calling_transport() {
        let transport = Arc::new(RecordingTransport {
            request: std::sync::Mutex::new(None),
        });
        let client = StudioClient::new(transport.clone());
        let error = block_on(client.list_tools()).unwrap_err();
        assert_eq!(error.status, Some(400));
        assert!(error.message.contains("X-Scarlett-Project"));
        assert!(transport.request.lock().unwrap().is_none());
    }

    #[test]
    fn project_is_forwarded_to_every_request() {
        let transport = Arc::new(RecordingTransport {
            request: std::sync::Mutex::new(None),
        });
        let client = StudioClient::new(transport.clone()).with_project_id("project/one");
        block_on(client.list_tools()).unwrap();
        let request = transport.request.lock().unwrap().take().unwrap();
        assert_eq!(request.project_id.as_deref(), Some("project/one"));
    }

    #[test]
    fn connection_labels_fall_back_to_the_connection_id_and_force_disconnect_url() {
        let labelled = json!({"connectionId": "connection-1", "label": "Personal Gmail"});
        assert_eq!(connection_label(&labelled), "Personal Gmail");
        let unlabelled = json!({"connectionId": "connection-2", "label": null});
        assert_eq!(connection_label(&unlabelled), "connection-2");
        assert_eq!(
            disconnect_url("composio", "connection/2", false),
            "/api/tool-providers/composio/connections/connection%2F2"
        );
        assert_eq!(
            disconnect_url("composio", "connection/2", true),
            "/api/tool-providers/composio/connections/connection%2F2?force=true"
        );
    }

    #[test]
    fn integration_dtos_keep_slug_and_connection_ids() {
        let transport = Arc::new(SequenceTransport::default());
        let client = StudioClient::new(transport.clone()).with_project_id("project");
        let toolkits = block_on(client.toolkits("composio")).unwrap();
        assert_eq!(toolkit_slug(&toolkits[0]), "gmail");
        assert_eq!(display_name(&toolkits[0]), "Gmail");
        let connections = block_on(client.connections("composio", "gmail")).unwrap();
        assert_eq!(connection_id(&connections[0]), "connection-1");
        assert_eq!(display_name(&connections[0]), "Personal Gmail");
        let requests = transport.requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .all(|request| request.project_id.as_deref() == Some("project"))
        );
        assert_eq!(
            requests[1].url,
            "/api/tool-providers/composio/connections?toolkit=gmail"
        );
    }

    struct DisconnectTransport {
        requests: std::sync::Mutex<Vec<RequestSpec>>,
        responses: std::sync::Mutex<Vec<Result<Value, ClientError>>>,
    }

    impl DisconnectTransport {
        fn new(responses: Vec<Result<Value, ClientError>>) -> Self {
            Self {
                requests: std::sync::Mutex::new(Vec::new()),
                responses: std::sync::Mutex::new(responses.into_iter().rev().collect()),
            }
        }
    }

    impl Transport for DisconnectTransport {
        fn execute(&self, request: RequestSpec) -> TransportFuture {
            self.requests.lock().unwrap().push(request);
            let response = self.responses.lock().unwrap().pop().unwrap();
            Box::pin(async move { response })
        }
    }

    #[test]
    fn disconnect_only_sends_force_after_an_explicit_second_request() {
        let pinned = ClientError::with_body(
            409,
            json!({
                "error": "Connection is still pinned by 1 agent(s). Pass ?force=true to disconnect anyway.",
                "agents": [{"id": "agent-1", "name": "Researcher"}]
            }),
        );
        let transport = Arc::new(DisconnectTransport::new(vec![
            Err(pinned.clone()),
            Ok(json!({"ok": true})),
        ]));
        let client = StudioClient::new(transport.clone()).with_project_id("project");
        let error =
            block_on(client.disconnect("provider/one", "connection one", false)).unwrap_err();
        assert_eq!(error, pinned);
        block_on(client.disconnect("provider/one", "connection one", true)).unwrap();
        let requests = transport.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].method, "DELETE");
        assert_eq!(
            requests[0].url,
            "/api/tool-providers/provider%2Fone/connections/connection%20one"
        );
        assert_eq!(
            requests[1].url,
            "/api/tool-providers/provider%2Fone/connections/connection%20one?force=true"
        );
    }

    #[test]
    fn forced_disconnect_failure_is_returned_without_another_request() {
        let pinned = ClientError::with_body(
            409,
            json!({"error": "Connection is still pinned by 1 agent(s). Pass ?force=true to disconnect anyway."}),
        );
        let transport = Arc::new(DisconnectTransport::new(vec![
            Err(pinned),
            Err(ClientError::new(Some(500), "delete failed")),
        ]));
        let client = StudioClient::new(transport.clone()).with_project_id("project");
        block_on(client.disconnect("provider", "connection", false)).unwrap_err();
        let error = block_on(client.disconnect("provider", "connection", true)).unwrap_err();
        assert_eq!(error.status, Some(500));
        assert_eq!(error.message, "delete failed");
        let requests = transport.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(!requests[0].url.contains("force=true"));
        assert!(requests[1].url.ends_with("?force=true"));
    }

    #[test]
    fn mcp_execution_unwraps_the_result_envelope() {
        struct ExecutionTransport;
        impl Transport for ExecutionTransport {
            fn execute(&self, _request: RequestSpec) -> TransportFuture {
                Box::pin(async { Ok(json!({"result": {"status": "suspended", "input": {}}})) })
            }
        }
        let client = StudioClient::new(Arc::new(ExecutionTransport)).with_project_id("project");
        let result =
            block_on(client.execute_mcp_tool("server", "tool", McpToolExecution::default()))
                .unwrap();
        assert_eq!(result["status"], "suspended");
        assert!(result.get("result").is_none());
    }

    #[test]
    fn task_lookup_uses_key_and_find_uses_raw_id() {
        let key_url = tasks_url(
            "server",
            TaskFilters {
                key: Some("hash/key".into()),
                limit: Some(1),
                ..Default::default()
            },
        );
        assert_eq!(key_url, "/api/mcp/server/tasks?key=hash%2Fkey&limit=1");
    }
}
