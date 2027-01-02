use std::collections::{HashMap, hash_map::Entry};
use std::convert::Infallible;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response, Sse, sse::{Event, KeepAlive}};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc};
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

use super::catalogue::Catalogue;
use super::project::{McpProject, Scope};
use super::protocol::{self, Context, RpcError};
use super::{Server, native_json, registry};
use crate::units::add_cors;

const MAX_SESSIONS: usize = 64;
const PENDING_REPLIES: usize = 2;
const MAX_IN_FLIGHT_DISPATCHES: usize = 8;
const MAX_REPLY_BYTES: usize = 2 * 1024 * 1024;
const SESSION_LIFETIME: Duration = Duration::from_secs(900);
const REVISION: &[&str] = &["2024-11-05"];

#[derive(Default)]
pub(super) struct Sessions(Mutex<HashMap<Uuid, Arc<Session>>>);

struct Session {
    project: McpProject,
    principal: Option<super::ApiPrincipal>,
    catalogue: Catalogue,
    replies: mpsc::Sender<Event>,
    dispatch: Semaphore,
    deadline: Instant,
}

struct Registration {
    sessions: Arc<Sessions>,
    id: Uuid,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(mut sessions) = self.sessions.0.lock() {
            sessions.remove(&self.id);
        }
    }
}

impl Sessions {
    fn insert(
        self: &Arc<Self>,
        scope: Scope,
        catalogue: Catalogue,
    ) -> Option<(Registration, mpsc::Receiver<Event>)> {
        let mut sessions = self.0.lock().ok()?;
        sessions.retain(|_, session| session.deadline > Instant::now() && !session.replies.is_closed());
        if sessions.len() >= MAX_SESSIONS {
            return None;
        }
        let id = Uuid::new_v4();
        let Entry::Vacant(entry) = sessions.entry(id) else {
            return None;
        };
        let (replies, receiver) = mpsc::channel(PENDING_REPLIES);
        entry.insert(Arc::new(Session {
            project: scope.project,
            principal: scope.principal,
            catalogue,
            replies,
            dispatch: Semaphore::new(MAX_IN_FLIGHT_DISPATCHES),
            deadline: Instant::now() + SESSION_LIFETIME,
        }));
        Some((Registration { sessions: Arc::clone(self), id }, receiver))
    }

    fn get(&self, id: Uuid, scope: &Scope) -> Option<Arc<Session>> {
        let sessions = self.0.lock().ok()?;
        sessions
            .get(&id)
            .filter(|session| session.deadline > Instant::now() && session.project == scope.project && session.principal == scope.principal)
            .cloned()
    }
}

pub(super) async fn open(request: Request, server: &Server) -> Response {
    let headers = request.headers();
    if request.method() != Method::GET {
        let mut response = (StatusCode::METHOD_NOT_ALLOWED, "Method not allowed").into_response();
        response.headers_mut().insert(header::ALLOW, HeaderValue::from_static("GET, OPTIONS"));
        add_cors(headers, response.headers_mut());
        return response;
    }
    let scope = match verified_scope(&request).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let Some((registration, receiver)) = server.legacy_sessions.insert(scope, Catalogue::new(server, &request)) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "MCP session capacity reached", headers);
    };
    let endpoint = Event::default().event("endpoint").data(format!(
        "/api/mcp/{}/messages?sessionId={}", registry::ID, registration.id,
    ));
    let deadline = Instant::now() + SESSION_LIFETIME;
    let replies = stream::unfold((registration, receiver), move |(registration, mut receiver)| async move {
        let reply = timeout_at(deadline, receiver.recv()).await.ok().flatten()?;
        Some((Ok::<_, Infallible>(reply), (registration, receiver)))
    });
    let mut response = Sse::new(stream::iter([Ok(endpoint)]).chain(replies))
        .keep_alive(KeepAlive::default())
        .into_response();
    add_cors(headers, response.headers_mut());
    response
}

pub(super) async fn submit(request: Request, server: &Server) -> Response {
    let headers = request.headers().clone();
    let Some(id) = session_id(request.uri().query()) else {
        return error(StatusCode::BAD_REQUEST, "A single valid sessionId is required", &headers);
    };
    let scope = match verified_scope(&request).await {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let Some(session) = server.legacy_sessions.get(id, &scope) else {
        return error(StatusCode::NOT_FOUND, "MCP session not found", &headers);
    };
    let catalogue = Catalogue::new(server, &request).restricted_to(&session.catalogue);
    let context = Context::verified(server, catalogue, scope);
    let message = match read_message(request).await {
        Ok(message) => message,
        Err(response) => return response,
    };
    if is_notification(&message) {
        if session.replies.is_closed() {
            return error(StatusCode::NOT_FOUND, "MCP session not found", &headers);
        }
        protocol::dispatch_message(&message, &context, REVISION).await;
        let mut response = StatusCode::ACCEPTED.into_response();
        add_cors(&headers, response.headers_mut());
        return response;
    }
    let Ok(_dispatch) = session.dispatch.try_acquire() else {
        return error(StatusCode::TOO_MANY_REQUESTS, "MCP session has too many requests in flight", &headers);
    };
    if session.replies.is_closed() {
        return error(StatusCode::NOT_FOUND, "MCP session not found", &headers);
    }
    let reply = protocol::dispatch_message(&message, &context, REVISION).await;
    if let Some(reply) = reply {
        if session.replies.is_closed() {
            return error(StatusCode::GONE, "MCP session disconnected during request", &headers);
        }
        let sent = timeout_at(session.deadline, session.replies.send(message_event(reply))).await;
        if !matches!(sent, Ok(Ok(()))) {
            return error(StatusCode::GONE, "MCP session disconnected during request", &headers);
        }
    }
    let mut response = StatusCode::ACCEPTED.into_response();
    add_cors(&headers, response.headers_mut());
    response
}

fn verified_scope(request: &Request) -> impl Future<Output = Result<Scope, Response>> + use<> {
    let headers = request.headers().clone();
    let scope = Scope::requested(request);
    async move {
        scope
            .map_err(|error| error.rest_headers(&headers))?
            .verify()
            .await
            .map_err(|error| error.rest_headers(&headers))
    }
}

fn is_notification(message: &Value) -> bool {
    message.as_object().is_some_and(|object| {
        !object.contains_key("id")
            && object.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
            && object.get("method").and_then(Value::as_str)
                .is_some_and(|method| method.starts_with("notifications/"))
    })
}

fn session_id(query: Option<&str>) -> Option<Uuid> {
    let mut ids = form_urlencoded::parse(query?.as_bytes()).filter(|(key, _)| key == "sessionId");
    let (_, id) = ids.next()?;
    if ids.next().is_some() {
        return None;
    }
    Uuid::parse_str(&id).ok()
}

async fn read_message(request: Request) -> Result<Value, Response> {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    if !protocol::json_content_type(headers) {
        return Err(error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Content-Type must be application/json", headers));
    }
    let bytes = to_bytes(body, protocol::BODY_LIMIT)
        .await
        .map_err(|_| error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large", headers))?;
    serde_json::from_slice(&bytes).map_err(|_| {
        native_json(StatusCode::BAD_REQUEST, protocol::rpc_error(Value::Null, RpcError::new(-32700, "Parse error")), headers)
    })
}

fn message_event(reply: Value) -> Event {
    let mut buffer = ReplyBuffer(Vec::new());
    let data = match serde_json::to_writer(&mut buffer, &reply).ok().and_then(|()| String::from_utf8(buffer.0).ok()) {
        Some(data) => data,
        None => protocol::rpc_error(
            reply.get("id").map_or(Value::Null, Value::clone),
            RpcError::new(-32603, "MCP reply exceeds the transport limit"),
        ).to_string(),
    };
    Event::default().event("message").data(data)
}

struct ReplyBuffer(Vec<u8>);

impl Write for ReplyBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_REPLY_BYTES - self.0.len() {
            return Err(io::Error::other("MCP reply exceeds the transport limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message}), headers)
}
