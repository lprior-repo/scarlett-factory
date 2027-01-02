use super::{HeaderMap, Request, Response, StatusCode, header, json, native_json};
use super::project::{Scope, ScopeError};
use axum::{body::to_bytes, http::Method};
use rig_reqwest::reqwest;
use rmcp::{RoleClient, ServiceExt, model::{CallToolRequestParams, CallToolResponse, PaginatedRequestParams, Tool}, service::{RunningService, client::ClientInitializeError}};
use rmcp::transport::streamable_http_client::{HttpStatusError, StreamableHttpClientTransport, StreamableHttpClientTransportConfig};
use serde_json::{Map, Value};
use std::{collections::{HashMap, HashSet}, error::Error, time::Duration};
use tokio::time::{sleep, timeout};
use url::Url;
use uuid::Uuid;

#[path = "mcp-remote-approval.rs"]
mod approval;

const MAX_BODY: usize = 1_048_576;
const MAX_TOOLS: usize = 512;
const MAX_PAGES: usize = 16;
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);

#[derive(Debug)]
enum Failure {
    Scope(ScopeError),
    Invalid,
    Unsupported,
    Missing,
    Database,
    Provider,
    TooLarge,
    Timeout,
    Authorization,
    RateLimited(Option<u64>),
    ApprovalRequired(Uuid),
    ApprovalInvalid,
    Busy,
}

impl Failure {
    fn response(self, headers: &HeaderMap) -> Response {
        if let Self::Scope(error) = self {
            return error.rest_headers(headers);
        }
        if let Self::ApprovalRequired(id) = self {
            return native_json(StatusCode::CONFLICT,
                json!({"error":"Tool call needs approval", "code":"approval_required", "approvalId":id}), headers);
        }
        let (status, code) = match self {
            Self::Scope(_) | Self::ApprovalRequired(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"mcp_failed"}), headers),
            Self::Invalid => (StatusCode::BAD_REQUEST, "invalid_mcp_request"),
            Self::Unsupported => (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_mcp_transport"),
            Self::Missing => (StatusCode::NOT_FOUND, "mcp_server_not_found"),
            Self::Database => (StatusCode::INTERNAL_SERVER_ERROR, "mcp_configuration_unavailable"),
            Self::Provider => (StatusCode::BAD_GATEWAY, "mcp_provider_failed"),
            Self::TooLarge => (StatusCode::BAD_GATEWAY, "mcp_provider_limit_exceeded"),
            Self::Timeout => (StatusCode::GATEWAY_TIMEOUT, "mcp_provider_timeout"),
            Self::Authorization => (StatusCode::FAILED_DEPENDENCY, "mcp_provider_authorization_required"),
            Self::RateLimited(_) => (StatusCode::TOO_MANY_REQUESTS, "mcp_provider_rate_limited"),
            Self::ApprovalInvalid => (StatusCode::FORBIDDEN, "mcp_approval_invalid"),
            Self::Busy => (StatusCode::SERVICE_UNAVAILABLE, "mcp_approval_capacity"),
        };
        let mut response = native_json(status, json!({"error":code}), headers);
        if let Self::RateLimited(Some(seconds)) = self
            && let Ok(value) = seconds.to_string().parse()
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        response
    }
}

#[derive(Clone, Copy)]
enum Operation<'a> {
    List,
    Detail(&'a str),
    Execute(&'a str),
}

fn route(request: &Request) -> Option<(&str, Operation<'_>)> {
    let (client, tail) = request.uri().path().strip_prefix("/api/mcp/")?.split_once('/')?;
    if client.is_empty() || client == super::registry::ID || client == "v0" {
        return None;
    }
    let operation = match (request.method(), tail) {
        (&Method::GET, "tools") => Operation::List,
        (&Method::GET, tail) => {
            let tool = tail.strip_prefix("tools/")?;
            if tool.is_empty() || tool.contains('/') { return None; }
            Operation::Detail(tool)
        }
        (&Method::POST, tail) => {
            let tool = tail.strip_prefix("tools/")?.strip_suffix("/execute")?;
            if tool.is_empty() || tool.contains('/') { return None; }
            Operation::Execute(tool)
        }
        _ => return None,
    };
    Some((client, operation))
}

pub(in crate::units) fn matches(request: &Request) -> bool {
    route(request).is_some() && query(request).any(|(key, _)| key == "server")
}

fn query(request: &Request) -> url::form_urlencoded::Parse<'_> {
    url::form_urlencoded::parse(request.uri().query().map_or("", |query| query).as_bytes())
}

pub(in crate::units) async fn handle(request: Request) -> Response {
    let headers = request.headers().clone();
    match dispatch(request).await {
        Ok(value) => native_json(StatusCode::OK, value, &headers),
        Err(error) => error.response(&headers),
    }
}

async fn dispatch(request: Request) -> Result<Value, Failure> {
    let (client, operation) = route(&request).ok_or(Failure::Missing)?;
    let client = decode(client)?;
    let mut names = query(&request).filter(|(key, _)| key == "server").map(|(_, value)| value);
    let server = names.next().filter(|server| !server.is_empty() && server.len() <= 256)
        .ok_or(Failure::Invalid)?;
    if names.next().is_some() { return Err(Failure::Invalid); }
    let scope = Scope::requested(&request).map_err(Failure::Scope)?.verify().await.map_err(Failure::Scope)?;
    let principal = scope.principal.as_ref().ok_or(Failure::Scope(ScopeError::AuthRequired))?;
    principal.require_user().map_err(|_| Failure::Scope(ScopeError::AuthRequired))?;
    let endpoint = Endpoint::load(&scope, &client, &server).await?;
    match operation {
        Operation::List => {
            let tools = endpoint.list().await?;
            Ok(json!({"tools":tools}))
        }
        Operation::Detail(tool) => {
            let tool = decode(tool)?;
            let tools = endpoint.list().await?;
            let tool = tools.into_iter().find(|record| record.name == tool.as_ref()).ok_or(Failure::Missing)?;
            serde_json::to_value(tool).map_err(|_| Failure::Provider)
        }
        Operation::Execute(tool) => {
            let tool = decode(tool)?.into_owned();
            let intent = approval::Intent::new(&scope, client.as_ref(), &server, &endpoint.version, tool)?;
            drop(names);
            drop(server);
            drop(client);
            let (arguments, id) = approval::admit(request, intent).await?;
            let result = endpoint.call(arguments, id).await?;
            Ok(json!({"result":result}))
        }
    }
}

fn decode(value: &str) -> Result<std::borrow::Cow<'_, str>, Failure> {
    crate::spa::percent_decode(value)
        .filter(|value| !value.is_empty() && value.len() <= 512 && !value.contains('\0'))
        .ok_or(Failure::Invalid)
}

struct Endpoint {
    version: String,
    url: Url,
    timeout: Duration,
}

impl Endpoint {
    async fn load(scope: &Scope, client: &str, server: &str) -> Result<Self, Failure> {
        let owner = scope.principal.as_ref().ok_or(Failure::Scope(ScopeError::AuthRequired))?.user_id();
        let (version, data): (String, Option<sqlx::types::Json<Value>>) = sqlx::query_as(
            r#"SELECT v.id, v.servers -> $5::text
               FROM scarlett_mcp_clients p JOIN scarlett_mcp_client_versions v
                 ON v.id=p."activeVersionId" AND v."mcpClientId"=p.id
               WHERE p."organizationId"=$1 AND p."projectId"=$2 AND p.id=$3
                 AND (p."authorId" IS NULL OR p."authorId"=$4)"#,
        )
        .bind(&scope.project.org_id).bind(&scope.project.project_id).bind(client).bind(owner).bind(server)
        .fetch_optional(&scope.pool).await.map_err(|_| Failure::Database)?.ok_or(Failure::Missing)?;
        let data = data.ok_or(Failure::Missing)?.0;
        if data["type"].as_str() != Some("http") { return Err(Failure::Unsupported); }
        let url = Url::parse(data["url"].as_str().ok_or(Failure::Invalid)?).map_err(|_| Failure::Invalid)?;
        if url.host().is_none() || !url.username().is_empty() || url.password().is_some()
            || url.fragment().is_some() || url.query().is_some()
            || !(url.scheme() == "https" || cfg!(test) && url.scheme() == "http")
        {
            return Err(Failure::Unsupported);
        }
        let millis = data["timeout"].as_u64().map_or(10_000, |value| value.clamp(100, 30_000));
        Ok(Self { version, url, timeout: Duration::from_millis(millis) })
    }

    async fn list(&self) -> Result<Vec<Tool>, Failure> {
        timeout(self.timeout, self.list_inner()).await.map_err(|_| Failure::Timeout)?
    }

    async fn list_inner(&self) -> Result<Vec<Tool>, Failure> {
        let mut service = self.connect(None).await?;
        let result = list_tools(&service).await;
        let _shutdown = service.close_with_timeout(Duration::from_millis(250)).await;
        result
    }

    async fn call(&self, call: approval::Call, id: Uuid) -> Result<rmcp::model::CallToolResult, Failure> {
        timeout(self.timeout, self.call_inner(call, id)).await.map_err(|_| Failure::Timeout)?
    }

    async fn call_inner(&self, call: approval::Call, id: Uuid) -> Result<rmcp::model::CallToolResult, Failure> {
        let mut service = self.connect(Some(id)).await?;
        let params = CallToolRequestParams::new(call.tool).with_arguments(call.arguments);
        let result = retry(|| service.call_tool_once(params.clone())).await;
        let _shutdown = service.close_with_timeout(Duration::from_millis(250)).await;
        match result? {
            CallToolResponse::Complete(value) => Ok(value),
            _ => Err(Failure::Unsupported),
        }
    }

    async fn connect(&self, id: Option<Uuid>) -> Result<RunningService<RoleClient, ()>, Failure> {
        let http = pinned_http(&self.url, self.timeout).await?;
        let mut config = StreamableHttpClientTransportConfig::with_uri(self.url.as_str().to_owned())
            .max_concurrent_requests(1)
            .max_json_response_size(MAX_BODY)
            .max_sse_event_size(MAX_BODY)
            .max_error_response_size(0)
            .reinit_on_expired_session(false);
        if let Some(id) = id {
            let value = id.to_string().parse().map_err(|_| Failure::Invalid)?;
            config = config.custom_headers(HashMap::from([(header::HeaderName::from_static("idempotency-key"), value)]));
        }
        if crate::launch_environment::var("SCARLETT_MCP_REMOTE_RESOURCE").as_deref() == Some(self.url.as_str())
            && let Some(token) = crate::launch_environment::var("SCARLETT_MCP_REMOTE_TOKEN")
        {
            config = config.auth_header(token);
        }
        for attempt in 0..2 {
            let transport = StreamableHttpClientTransport::with_client(http.clone(), config.clone());
            match ().serve(transport).await {
                Ok(service) => return Ok(service),
                Err(error) => backoff(classify_start(&error), attempt).await?,
            }
        }
        Err(Failure::Provider)
    }
}

async fn pinned_http(url: &Url, timeout: Duration) -> Result<reqwest::Client, Failure> {
    let host = url.host_str().ok_or(Failure::Invalid)?;
    let port = url.port_or_known_default().ok_or(Failure::Invalid)?;
    let host = host.trim_matches(['[', ']']);
    let addresses = tokio::net::lookup_host((host, port)).await.map_err(|_| Failure::Provider)?;
    let mut allowed = Vec::new();
    for address in addresses.take(16) {
        let ip = address.ip().to_canonical();
        if !(public_ip(ip) || cfg!(test) && ip.is_loopback()) { return Err(Failure::Unsupported); }
        allowed.push(address);
    }
    if allowed.is_empty() { return Err(Failure::Provider); }
    reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &allowed).timeout(timeout)
        .build().map_err(|_| Failure::Provider)
}

fn public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0 || a == 10 || a == 127 || a >= 224 || a == 169 && b == 254
                || a == 172 && (16..=31).contains(&b) || a == 192 && b == 168
                || a == 100 && (64..=127).contains(&b) || a == 192 && b == 0
                || a == 198 && (b == 18 || b == 19) || a == 198 && b == 51 && c == 100
                || a == 203 && b == 0 && c == 113)
        }
        std::net::IpAddr::V6(ip) => {
            let [a,b,_,_,_,_,_,_] = ip.segments();
            a & 0xe000 == 0x2000 && a != 0x2002 && !(a == 0x2001 && (b < 0x0200 || b == 0x0db8))
        }
    }
}

async fn list_tools(service: &RunningService<RoleClient, ()>) -> Result<Vec<Tool>, Failure> {
    let mut tools = Vec::new();
    let mut cursors = HashSet::new();
    let mut params = None;
    for _ in 0..MAX_PAGES {
        let page = retry(|| service.list_tools(params.clone())).await?;
        if tools.len().saturating_add(page.tools.len()) > MAX_TOOLS { return Err(Failure::TooLarge); }
        tools.extend(page.tools);
        let Some(cursor) = page.next_cursor else { return Ok(tools); };
        if cursor.len() > 1024 || !cursors.insert(cursor.clone()) { return Err(Failure::TooLarge); }
        params = Some(PaginatedRequestParams::default().with_cursor(Some(cursor)));
    }
    Err(Failure::TooLarge)
}

async fn retry<T, F>(mut send: impl FnMut() -> F) -> Result<T, Failure>
where F: Future<Output = Result<T, rmcp::ServiceError>>,
{
    for attempt in 0..2 {
        match send().await {
            Ok(result) => return Ok(result),
            Err(error) => {
                let failure = if error.is_authorization_required() { Failure::Authorization } else { provider_error(&error) };
                backoff(failure, attempt).await?;
            }
        }
    }
    Err(Failure::Provider)
}

fn classify_start(error: &ClientInitializeError) -> Failure {
    if error.is_authorization_required() { Failure::Authorization } else { provider_error(error) }
}

fn provider_error(error: &(dyn Error + 'static)) -> Failure {
    let mut source = Some(error);
    for _ in 0..8 {
        let Some(current) = source else { break; };
        if let Some(status) = current.downcast_ref::<HttpStatusError>() && status.status == 429 {
            return Failure::RateLimited(status.retry_after.as_deref().and_then(|value| value.parse().ok()));
        }
        source = current.source();
    }
    Failure::Provider
}

async fn backoff(failure: Failure, attempt: usize) -> Result<(), Failure> {
    if attempt == 0 && let Failure::RateLimited(seconds) = failure {
        let delay = seconds.map_or(Duration::from_secs(1), Duration::from_secs);
        if delay <= MAX_RETRY_DELAY {
            sleep(delay).await;
            return Ok(());
        }
    }
    Err(failure)
}
