use std::cell::RefCell;
use std::fmt::{self, Display};
use std::pin::Pin;
use std::rc::Rc;

#[cfg(target_arch = "wasm32")]
use gloo_net::http::{Method, Request};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::model::{
    Answer, CommandLog, ControlAcknowledgement, ListQuery, Page, Question, Run, RunFile, RunUsage,
    Stage,
};

pub const RUN_API_MOUNTED: bool = false;

const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
}

impl ApiError {
    pub fn http(status: u16, message: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            code: None,
            message: message.into(),
        }
    }

    pub fn transport(message: impl Into<String>) -> Self {
        Self {
            status: None,
            code: None,
            message: message.into(),
        }
    }

    pub fn unsupported() -> Self {
        Self::transport("This operation is not available in the test transport.")
    }

    pub fn backend_unavailable() -> Self {
        Self {
            status: None,
            code: Some("run_api_unavailable".to_owned()),
            message: "The run API is not mounted on this Scarlett server. Run screens, events, and logs are unavailable.".to_owned(),
        }
    }
}

impl Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status {
            Some(status) => write!(formatter, "{} (HTTP {status})", self.message),
            None => formatter.write_str(&self.message),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl RequestMethod {
    #[cfg(target_arch = "wasm32")]
    fn http(self) -> Method {
        match self {
            Self::Get => Method::GET,
            Self::Post => Method::POST,
            Self::Put => Method::PUT,
            Self::Patch => Method::PATCH,
            Self::Delete => Method::DELETE,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RequestSpec {
    pub method: RequestMethod,
    pub url: String,
    pub project: String,
    pub accept: String,
    pub body: Option<Value>,
}

impl RequestSpec {
    pub fn new(method: RequestMethod, url: impl Into<String>, project: &str) -> Self {
        Self {
            method,
            url: url.into(),
            project: project.to_owned(),
            accept: "application/json".to_owned(),
            body: None,
        }
    }

    pub fn header(&self, _name: &str) -> Option<&str> {
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseSpec {
    pub status: u16,
    pub content_type: String,
    pub body: String,
}

impl ResponseSpec {
    pub fn json(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: "application/json".to_owned(),
            body: body.into(),
        }
    }

    pub fn text(status: u16, content_type: &str, body: impl Into<String>) -> Self {
        Self {
            status,
            content_type: content_type.to_owned(),
            body: body.into(),
        }
    }
}

pub trait Transport {
    fn execute<'a>(&'a self, request: RequestSpec)
    -> BoxFuture<'a, Result<ResponseSpec, ApiError>>;
}

#[derive(Clone)]
pub struct Api {
    transport: Rc<dyn Transport>,
    mounted: bool,
}

impl PartialEq for Api {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.transport, &other.transport)
    }
}

impl Default for Api {
    fn default() -> Self {
        Self::http()
    }
}

impl fmt::Debug for Api {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Api").finish_non_exhaustive()
    }
}

impl Api {
    pub fn new(transport: Rc<dyn Transport>) -> Self {
        Self {
            transport,
            mounted: RUN_API_MOUNTED,
        }
    }

    #[cfg(test)]
    pub fn new_mounted_for_tests(transport: Rc<dyn Transport>) -> Self {
        Self {
            transport,
            mounted: true,
        }
    }

    pub fn http() -> Self {
        Self::new(Rc::new(HttpTransport))
    }

    pub fn transport(&self) -> Rc<dyn Transport> {
        self.transport.clone()
    }

    async fn send(&self, request: RequestSpec) -> Result<ResponseSpec, ApiError> {
        if !self.mounted {
            return Err(ApiError::backend_unavailable());
        }
        self.transport.execute(request).await
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestSpec) -> Result<T, ApiError> {
        let response = self.send(request).await?;
        decode_json(response)
    }

    async fn empty(&self, request: RequestSpec) -> Result<(), ApiError> {
        let response = self.send(request).await?;
        if (200..300).contains(&response.status) {
            Ok(())
        } else {
            Err(decode_error(&response))
        }
    }

    pub async fn list_runs(&self, project: &str, query: &ListQuery) -> Result<Page<Run>, ApiError> {
        self.json(RequestSpec::new(
            RequestMethod::Get,
            list_url(query),
            project,
        ))
        .await
    }

    pub async fn run(&self, project: &str, id: &str) -> Result<Run, ApiError> {
        self.json(RequestSpec::new(
            RequestMethod::Get,
            run_url(id, ""),
            project,
        ))
        .await
    }

    pub async fn stages(&self, project: &str, id: &str) -> Result<Page<Stage>, ApiError> {
        self.json(RequestSpec::new(
            RequestMethod::Get,
            run_url(id, "/stages?page[limit]=100"),
            project,
        ))
        .await
    }

    pub async fn questions(&self, project: &str, id: &str) -> Result<Page<Question>, ApiError> {
        self.json(RequestSpec::new(
            RequestMethod::Get,
            run_url(id, "/questions?page[limit]=100"),
            project,
        ))
        .await
    }

    pub async fn usage(&self, project: &str, id: &str) -> Result<RunUsage, ApiError> {
        self.json(RequestSpec::new(
            RequestMethod::Get,
            run_url(id, "/usage"),
            project,
        ))
        .await
    }

    pub async fn files(&self, project: &str, id: &str) -> Result<Page<RunFile>, ApiError> {
        self.json(RequestSpec::new(
            RequestMethod::Get,
            run_url(id, "/files?page[limit]=100"),
            project,
        ))
        .await
    }

    pub async fn events(
        &self,
        project: &str,
        id: &str,
        after: Option<u64>,
        limit: u64,
    ) -> Result<super::model::EventPage, ApiError> {
        let after = after.map_or_else(String::new, |after| format!("&after={after}"));
        self.json(RequestSpec::new(
            RequestMethod::Get,
            run_url(id, &format!("/events?limit={limit}{after}")),
            project,
        ))
        .await
    }

    pub async fn command_log(
        &self,
        project: &str,
        id: &str,
        stage: &str,
        offset: u64,
        limit: u64,
    ) -> Result<CommandLog, ApiError> {
        let suffix = format!(
            "/stages/{}/logs/output?offset={offset}&limit={limit}",
            encode(stage)
        );
        self.json(RequestSpec::new(
            RequestMethod::Get,
            run_url(id, &suffix),
            project,
        ))
        .await
    }

    pub async fn context_window(
        &self,
        project: &str,
        id: &str,
        stage: &str,
    ) -> Result<Value, ApiError> {
        let suffix = format!("/stages/{}/context-window", encode(stage));
        self.json(RequestSpec::new(
            RequestMethod::Get,
            run_url(id, &suffix),
            project,
        ))
        .await
    }

    pub async fn update_title(
        &self,
        project: &str,
        id: &str,
        title: &str,
    ) -> Result<Run, ApiError> {
        let mut request = RequestSpec::new(RequestMethod::Patch, run_url(id, ""), project);
        request.body = Some(serde_json::json!({"title": title}));
        self.json(request).await
    }

    pub async fn cancel(&self, project: &str, id: &str) -> Result<u16, ApiError> {
        let response = self
            .send(action_request(
                project,
                id,
                "cancel",
                RequestMethod::Post,
                None,
            ))
            .await?;
        if (200..300).contains(&response.status) {
            Ok(response.status)
        } else {
            Err(decode_error(&response))
        }
    }

    pub async fn retry(&self, project: &str, id: &str) -> Result<Run, ApiError> {
        self.json(action_request(
            project,
            id,
            "retry",
            RequestMethod::Post,
            None,
        ))
        .await
    }

    pub async fn archive(&self, project: &str, id: &str) -> Result<Run, ApiError> {
        self.action(project, id, "archive", RequestMethod::Post, None)
            .await
    }

    pub async fn unarchive(&self, project: &str, id: &str) -> Result<Run, ApiError> {
        self.action(project, id, "unarchive", RequestMethod::Post, None)
            .await
    }

    pub async fn approve(&self, project: &str, id: &str) -> Result<Run, ApiError> {
        self.action(project, id, "approve", RequestMethod::Post, None)
            .await
    }

    pub async fn deny(
        &self,
        project: &str,
        id: &str,
        reason: Option<&str>,
    ) -> Result<Run, ApiError> {
        let body = reason.map(|reason| serde_json::json!({"reason": reason}));
        self.action(project, id, "deny", RequestMethod::Post, body)
            .await
    }

    pub async fn delete(&self, project: &str, id: &str) -> Result<(), ApiError> {
        self.empty(RequestSpec::new(
            RequestMethod::Delete,
            run_url(id, ""),
            project,
        ))
        .await
    }

    pub async fn steer(
        &self,
        project: &str,
        id: &str,
        text: &str,
    ) -> Result<ControlAcknowledgement, ApiError> {
        let body = serde_json::json!({"text": text, "interrupt": false});
        self.action(project, id, "steer", RequestMethod::Post, Some(body))
            .await
    }

    pub async fn interrupt(
        &self,
        project: &str,
        id: &str,
    ) -> Result<ControlAcknowledgement, ApiError> {
        self.action(project, id, "interrupt", RequestMethod::Post, None)
            .await
    }

    pub async fn answer(
        &self,
        project: &str,
        id: &str,
        question: &str,
        answer: &Answer,
    ) -> Result<(), ApiError> {
        let suffix = format!("/questions/{}/answer", encode(question));
        let mut request = RequestSpec::new(RequestMethod::Post, run_url(id, &suffix), project);
        request.body = Some(
            serde_json::to_value(answer).map_err(|error| ApiError::transport(error.to_string()))?,
        );
        self.empty(request).await
    }

    pub async fn preview(
        &self,
        project: &str,
        id: &str,
        port: u16,
        expires_in_secs: u64,
    ) -> Result<String, ApiError> {
        let body = serde_json::json!({"port": port, "expires_in_secs": expires_in_secs});
        let response: Value = self
            .action(project, id, "preview", RequestMethod::Post, Some(body))
            .await?;
        response
            .get("url")
            .and_then(Value::as_str)
            .filter(|url| local_path(url))
            .map(str::to_owned)
            .ok_or_else(|| ApiError::transport("Preview response did not contain a local URL."))
    }

    async fn action<T: DeserializeOwned>(
        &self,
        project: &str,
        id: &str,
        action: &str,
        method: RequestMethod,
        body: Option<Value>,
    ) -> Result<T, ApiError> {
        self.json(action_request(project, id, action, method, body))
            .await
    }
}

fn action_request(
    project: &str,
    id: &str,
    action: &str,
    method: RequestMethod,
    body: Option<Value>,
) -> RequestSpec {
    let mut request = RequestSpec::new(method, run_url(id, &format!("/{action}")), project);
    request.body = body;
    request
}

pub fn encode(value: &str) -> String {
    utf8_percent_encode(value, COMPONENT).to_string()
}

pub fn run_url(id: &str, suffix: &str) -> String {
    format!("/api/v1/runs/{}{}", encode(id), suffix)
}

pub fn list_url(query: &ListQuery) -> String {
    let mut parts = vec![
        format!("page[limit]={}", query.limit),
        format!("page[offset]={}", query.offset),
        format!("include_archived={}", query.include_archived),
    ];
    if let Some(parent) = &query.parent_id {
        parts.push(format!("parent_id={}", encode(parent)));
    }
    for status in &query.statuses {
        parts.push(format!("status={}", encode(status)));
    }
    if let Some(sort) = &query.sort {
        parts.push(format!("sort={}", encode(sort)));
    }
    parts.push(format!("direction={}", query.direction));
    format!("/api/v1/runs?{}", parts.join("&"))
}

pub fn local_path(value: &str) -> bool {
    value.starts_with('/') && !value.starts_with("//") && !value.contains(['\\', '\r', '\n'])
}

pub fn navigate_local(value: &str) -> bool {
    if !local_path(value) {
        return false;
    }
    let Some(window) = web_sys::window() else {
        return false;
    };
    window.location().set_href(value).is_ok()
}

fn decode_json<T: DeserializeOwned>(response: ResponseSpec) -> Result<T, ApiError> {
    if !(200..300).contains(&response.status) {
        return Err(decode_error(&response));
    }
    serde_json::from_str(&response.body)
        .map_err(|error| ApiError::transport(format!("Invalid Factory response: {error}")))
}

fn decode_text(response: ResponseSpec, expected: &str) -> Result<String, ApiError> {
    if !(200..300).contains(&response.status) {
        return Err(decode_error(&response));
    }
    if !response
        .content_type
        .to_ascii_lowercase()
        .contains(expected)
    {
        return Err(ApiError::http(
            response.status,
            format!(
                "Factory returned {}, expected {expected}.",
                response.content_type
            ),
        ));
    }
    Ok(response.body)
}

fn decode_error(response: &ResponseSpec) -> ApiError {
    let parsed = serde_json::from_str::<Value>(&response.body).ok();
    let first_error = parsed.as_ref().and_then(|body| {
        body.get("errors")
            .and_then(Value::as_array)
            .and_then(|errors| errors.first())
    });
    let message = first_error
        .and_then(|error| error.get("detail").or_else(|| error.get("message")))
        .and_then(Value::as_str)
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|body| body.get("message").and_then(Value::as_str))
        })
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|body| body.get("error").and_then(Value::as_str))
        })
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Factory returned HTTP {}.", response.status));
    let code = first_error
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .or_else(|| {
            parsed
                .as_ref()
                .and_then(|body| body.get("code").and_then(Value::as_str))
        })
        .map(str::to_owned);
    ApiError {
        status: Some(response.status),
        code,
        message,
    }
}

pub struct HttpTransport;

#[cfg(target_arch = "wasm32")]
impl Transport for HttpTransport {
    fn execute<'a>(
        &'a self,
        request: RequestSpec,
    ) -> BoxFuture<'a, Result<ResponseSpec, ApiError>> {
        Box::pin(async move {
            let builder = Request::get(&request.url)
                .method(request.method.http())
                .header("accept", &request.accept);
            let builder = match &request.body {
                Some(body) => builder
                    .json(body)
                    .map_err(|error| ApiError::transport(error.to_string()))?,
                None => builder,
            };
            let response = builder
                .send()
                .await
                .map_err(|error| ApiError::transport(error.to_string()))?;
            let status = response.status();
            let content_type = response
                .headers()
                .get("content-type")
                .cloned()
                .unwrap_or_default();
            let body = response
                .text()
                .await
                .map_err(|error| ApiError::transport(error.to_string()))?;
            Ok(ResponseSpec {
                status,
                content_type,
                body,
            })
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Transport for HttpTransport {
    fn execute<'a>(
        &'a self,
        _request: RequestSpec,
    ) -> BoxFuture<'a, Result<ResponseSpec, ApiError>> {
        Box::pin(async {
            Err(ApiError::transport(
                "HTTP transport requires a browser target.",
            ))
        })
    }
}

#[derive(Default)]
pub struct RecordingTransport {
    pub requests: RefCell<Vec<RequestSpec>>,
    pub responses: RefCell<Vec<Result<ResponseSpec, ApiError>>>,
}

impl RecordingTransport {
    pub fn with_responses(responses: Vec<Result<ResponseSpec, ApiError>>) -> Rc<Self> {
        Rc::new(Self {
            requests: RefCell::new(Vec::new()),
            responses: RefCell::new(responses.into_iter().rev().collect()),
        })
    }
}

impl Transport for RecordingTransport {
    fn execute<'a>(
        &'a self,
        request: RequestSpec,
    ) -> BoxFuture<'a, Result<ResponseSpec, ApiError>> {
        self.requests.borrow_mut().push(request);
        let response = self
            .responses
            .borrow_mut()
            .pop()
            .unwrap_or_else(|| Err(ApiError::transport("No stubbed response.")));
        Box::pin(async move { response })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parity::s4::common::action_message;

    #[test]
    fn error_decoding_preserves_nested_code_for_answer_actions() {
        let response = ResponseSpec::json(
            409,
            r#"{"errors":[{"detail":"Answer the question","code":"use_answer_endpoint"}]}"#,
        );
        let error = decode_error(&response);
        assert_eq!(error.code.as_deref(), Some("use_answer_endpoint"));
        assert_eq!(
            action_message(&error, "cancel"),
            "Run is blocked on a question; answer the question first."
        );
    }

    #[test]
    fn unmounted_api_never_calls_transport() {
        let transport = RecordingTransport::with_responses(vec![]);
        let api = Api::new(transport.clone());
        let error = futures::executor::block_on(api.run("project", "run")).unwrap_err();
        assert_eq!(error.code.as_deref(), Some("run_api_unavailable"));
        assert!(transport.requests.borrow().is_empty());
    }

    #[test]
    fn events_use_contract_cursor_and_do_not_send_project_auth_header() {
        let transport = RecordingTransport::with_responses(vec![Ok(ResponseSpec::json(
            200,
            r#"{"data":[],"meta":{"has_more":false},"event_contract_version":6}"#,
        ))]);
        let api = Api::new_mounted_for_tests(transport.clone());
        let page = futures::executor::block_on(api.events("project", "run", Some(41), 50)).unwrap();
        assert_eq!(page.event_contract_version, 6);
        let requests = transport.requests.borrow();
        assert_eq!(requests[0].url, "/api/v1/runs/run/events?limit=50&after=41");
        assert_eq!(requests[0].header("x-scarlett-project"), None);
    }
}
