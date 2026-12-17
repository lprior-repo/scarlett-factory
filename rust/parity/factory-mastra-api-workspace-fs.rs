use axum::http::{HeaderMap, Method, StatusCode};
use serde_json::{Value, json};

use super::super::factory_request_auth::RequestAuth;
use super::{ProjectReads, Request, body_error, body_json, invalid_body, invalid_query, native_json, query, required_path, string_fields_issues};

const UNCONFIGURED: &str = "No workspace filesystem configured";

#[derive(Clone, Copy)]
pub(super) enum Route {
    Read,
    List,
    Stat,
    Delete,
    Write,
    Mkdir,
}

impl Route {
    pub(super) fn match_route(method: &Method, path: &str) -> Option<Self> {
        match (method, path) {
            (&Method::GET, "fs/read") => Some(Self::Read),
            (&Method::GET, "fs/list") => Some(Self::List),
            (&Method::GET, "fs/stat") => Some(Self::Stat),
            (&Method::DELETE, "fs/delete") => Some(Self::Delete),
            (&Method::POST, "fs/write") => Some(Self::Write),
            (&Method::POST, "fs/mkdir") => Some(Self::Mkdir),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Encoding {
    Utf8,
    Base64,
}

impl Encoding {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "" | "utf-8" | "utf8" => Some(Self::Utf8),
            "base64" => Some(Self::Base64),
            _ => None,
        }
    }
}

enum Operation {
    Read(Encoding),
    List(bool),
    Stat,
    Delete { recursive: bool, force: bool },
    Write { content: String, encoding: Encoding, recursive: bool },
    Mkdir(bool),
}

struct Command {
    path: String,
    operation: Operation,
}

fn boolean(value: &str) -> Option<bool> {
    match value {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn issue(field: &str, expected: &str, received: &str) -> Value {
    json!({"field": field, "message": format!("Invalid input: expected {expected}, received {received}")})
}

fn query_flag(request: &Request, field: &str, issues: &mut Vec<Value>) -> bool {
    let Some(value) = query(request, field) else { return false };
    match boolean(&value) {
        Some(value) => value,
        None => {
            issues.push(issue(field, "boolean", "string"));
            false
        }
    }
}

fn from_query(request: &Request, route: Route) -> Result<Command, axum::response::Response> {
    let path = required_path(request)?;
    let mut issues = Vec::new();
    let operation = match route {
        Route::Read => {
            let encoding = query(request, "encoding");
            match Encoding::parse(encoding.as_deref().map_or("utf-8", |value| value)) {
                Some(encoding) => Operation::Read(encoding),
                None => return Err(invalid_query(vec![encoding_issue()], request)),
            }
        }
        Route::List => Operation::List(query_flag(request, "recursive", &mut issues)),
        Route::Delete => Operation::Delete {
            recursive: query_flag(request, "recursive", &mut issues),
            force: query_flag(request, "force", &mut issues),
        },
        _ => Operation::Stat,
    };
    if !issues.is_empty() {
        return Err(invalid_query(issues, request));
    }
    Ok(Command { path, operation })
}

fn encoding_issue() -> Value {
    json!({"field": "encoding", "message": "Invalid option: expected one of \"utf-8\"|\"base64\""})
}

fn body_flag(value: &Value) -> Result<bool, Value> {
    match value.get("recursive") {
        None => Ok(true),
        Some(Value::Bool(value)) => Ok(*value),
        Some(Value::String(value)) => boolean(value).ok_or_else(|| issue("recursive", "boolean", "string")),
        Some(value) => {
            let kind = match value {
                Value::Null => "null",
                Value::Number(_) => "number",
                Value::Array(_) => "array",
                _ => "object",
            };
            Err(issue("recursive", "boolean", kind))
        }
    }
}

fn from_body(parts: &axum::http::request::Parts, mut value: Value, write: bool) -> Result<Command, axum::response::Response> {
    let fields: &[&str] = if write { &["path", "content"] } else { &["path"] };
    let mut issues = string_fields_issues(&value, fields);
    let encoding = match value.get("encoding") {
        Some(Value::String(value)) if write && value == "base64" => Encoding::Base64,
        None => Encoding::Utf8,
        Some(value) => {
            if write && value.as_str() != Some("utf-8") {
                issues.push(encoding_issue());
            }
            Encoding::Utf8
        }
    };
    let recursive = match body_flag(&value) {
        Ok(recursive) => recursive,
        Err(issue) => {
            issues.push(issue);
            false
        }
    };
    if !issues.is_empty() {
        return Err(invalid_body(parts, issues));
    }
    let path = match value.get_mut("path").map(Value::take) {
        Some(Value::String(path)) if !path.is_empty() => path,
        _ => {
            let message = if write { "Path and content are required" } else { "Path is required" };
            return Err(body_error(parts, StatusCode::BAD_REQUEST, message));
        }
    };
    let operation = if write {
        match value.get_mut("content").map(Value::take) {
            Some(Value::String(content)) => Operation::Write { content, encoding, recursive },
            _ => return Err(body_error(parts, StatusCode::BAD_REQUEST, "Path and content are required")),
        }
    } else {
        Operation::Mkdir(recursive)
    };
    Ok(Command { path, operation })
}

pub(super) async fn handle(storage: &ProjectReads, auth: &RequestAuth, id: &str, route: Route, request: Request) -> axum::response::Response {
    if matches!(route, Route::Write | Route::Mkdir) {
        let (parts, value) = match body_json(request).await {
            Ok(parsed) => parsed,
            Err((parts, status)) => return body_error(&parts, status, "Invalid request body"),
        };
        return match from_body(&parts, value, matches!(route, Route::Write)) {
            Ok(command) => execute(storage, auth, id, command, &parts.headers).await,
            Err(response) => response,
        };
    }
    if request.uri().query().is_some_and(|query| query.len() > 8192) {
        return native_json(StatusCode::URI_TOO_LONG, json!({"error":"Workspace query is too large"}), request.headers());
    }
    match from_query(&request, route) {
        Ok(command) => execute(storage, auth, id, command, request.headers()).await,
        Err(response) => response,
    }
}

fn missing(command: &Command, headers: &HeaderMap) -> axum::response::Response {
    let (status, data) = if matches!(command.operation, Operation::List(_)) {
        (StatusCode::OK, json!({"path": command.path, "entries": [], "error": UNCONFIGURED}))
    } else {
        (StatusCode::NOT_FOUND, json!({"error": UNCONFIGURED}))
    };
    native_json(status, data, headers)
}

#[cfg(target_os = "linux")]
#[path = "factory-mastra-api-workspace-native-fs.rs"]
mod native;
#[cfg(target_os = "linux")]
use native::execute;
#[cfg(target_os = "linux")]
pub(super) use native::{IO_SLOTS, detail, discovery};

#[cfg(not(target_os = "linux"))]
async fn execute(_: &ProjectReads, _: &RequestAuth, _: &str, command: Command, headers: &HeaderMap) -> axum::response::Response {
    missing(&command, headers)
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn discovery(_: &ProjectReads, _: &RequestAuth, headers: &HeaderMap) -> axum::response::Response {
    native_json(StatusCode::OK, json!({"workspaces": []}), headers)
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn detail(_: &ProjectReads, _: &RequestAuth, _: &str, headers: &HeaderMap) -> axum::response::Response {
    not_configured(headers)
}

fn not_configured(headers: &HeaderMap) -> axum::response::Response {
    native_json(StatusCode::OK, json!({"isWorkspaceConfigured": false}), headers)
}
