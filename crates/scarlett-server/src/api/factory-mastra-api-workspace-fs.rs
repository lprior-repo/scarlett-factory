use axum::http::{HeaderMap, Method, StatusCode};
use serde_json::{Value, json};

use super::super::factory_request_auth::RequestAuth;
use super::{
    ProjectReads, Request, body_error, body_json, invalid_body, invalid_query, native_json, query,
    required_path, string_fields_issues,
};

const UNCONFIGURED: &str = "No workspace filesystem configured";

#[derive(Clone, Copy)]
pub(super) enum Route {
    Query(QueryRoute),
    Write,
    Mkdir,
}

#[derive(Clone, Copy)]
pub(super) enum QueryRoute {
    Read,
    List,
    Stat,
    Delete,
}

impl Route {
    pub(super) fn match_route(method: &Method, path: &str) -> Option<Self> {
        match (method, path) {
            (&Method::GET, "fs/read") => Some(Self::Query(QueryRoute::Read)),
            (&Method::GET, "fs/list") => Some(Self::Query(QueryRoute::List)),
            (&Method::GET, "fs/stat") => Some(Self::Query(QueryRoute::Stat)),
            (&Method::DELETE, "fs/delete") => Some(Self::Query(QueryRoute::Delete)),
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

#[derive(Clone, Copy)]
enum ReadOperation {
    Read(Encoding),
    List(bool),
    Stat,
}

enum Operation {
    Read(ReadOperation),
    Mutation(Mutation),
}

enum Mutation {
    Write {
        content: String,
        encoding: Encoding,
        recursive: bool,
    },
    Mkdir {
        recursive: bool,
    },
    Delete {
        recursive: bool,
        force: bool,
    },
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
    let Some(value) = query(request, field) else {
        return false;
    };
    match boolean(&value) {
        Some(value) => value,
        None => {
            issues.push(issue(field, "boolean", "string"));
            false
        }
    }
}

fn from_query(request: &Request, route: QueryRoute) -> Result<Command, axum::response::Response> {
    let path = required_path(request)?;
    let mut issues = Vec::new();
    let operation = match route {
        QueryRoute::Read => {
            let encoding = query(request, "encoding");
            match Encoding::parse(encoding.as_deref().map_or("utf-8", |value| value)) {
                Some(encoding) => Operation::Read(ReadOperation::Read(encoding)),
                None => return Err(invalid_query(vec![encoding_issue()], request)),
            }
        }
        QueryRoute::List => Operation::Read(ReadOperation::List(query_flag(
            request,
            "recursive",
            &mut issues,
        ))),
        QueryRoute::Delete => Operation::Mutation(Mutation::Delete {
            recursive: query_flag(request, "recursive", &mut issues),
            force: query_flag(request, "force", &mut issues),
        }),
        QueryRoute::Stat => Operation::Read(ReadOperation::Stat),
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
        Some(Value::String(value)) => {
            boolean(value).ok_or_else(|| issue("recursive", "boolean", "string"))
        }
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

fn from_body(
    parts: &axum::http::request::Parts,
    mut value: Value,
    write: bool,
) -> Result<Command, axum::response::Response> {
    let fields: &[&str] = if write {
        &["path", "content"]
    } else {
        &["path"]
    };
    let mut issues = string_fields_issues(&value, fields);
    if write
        && let Some(encoding) = value.get("encoding")
        && !matches!(encoding.as_str(), Some("base64" | "utf-8"))
    {
        issues.push(encoding_issue());
    }
    let recursive = match body_flag(&value) {
        Ok(recursive) => recursive,
        Err(issue) => {
            issues.push(issue);
            return Err(invalid_body(parts, issues));
        }
    };
    if !issues.is_empty() {
        return Err(invalid_body(parts, issues));
    }
    let path = match value.get_mut("path").map(Value::take) {
        Some(Value::String(path)) if !path.is_empty() => path,
        _ => {
            let message = if write {
                "Path and content are required"
            } else {
                "Path is required"
            };
            return Err(body_error(parts, StatusCode::BAD_REQUEST, message));
        }
    };
    let mutation = if write {
        let encoding = if value["encoding"] == "base64" {
            Encoding::Base64
        } else {
            Encoding::Utf8
        };
        let Value::String(content) = value["content"].take() else {
            return Err(body_error(
                parts,
                StatusCode::BAD_REQUEST,
                "Path and content are required",
            ));
        };
        Mutation::Write {
            content,
            encoding,
            recursive,
        }
    } else {
        Mutation::Mkdir { recursive }
    };
    Ok(Command {
        path,
        operation: Operation::Mutation(mutation),
    })
}

pub(super) async fn handle(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    route: Route,
    request: Request,
) -> axum::response::Response {
    let Route::Query(query_route) = route else {
        let (parts, value) = match body_json(request).await {
            Ok(parsed) => parsed,
            Err((parts, status)) => return body_error(&parts, status, "Invalid request body"),
        };
        return match from_body(&parts, value, matches!(route, Route::Write)) {
            Ok(command) => execute(storage, auth, id, command, &parts.headers).await,
            Err(response) => response,
        };
    };
    if request
        .uri()
        .query()
        .is_some_and(|query| query.len() > 8192)
    {
        return super::error_response(
            StatusCode::URI_TOO_LONG,
            "Workspace query is too large",
            request.headers(),
        );
    }
    match from_query(&request, query_route) {
        Ok(command) => execute(storage, auth, id, command, request.headers()).await,
        Err(response) => response,
    }
}

fn missing(path: &str, list: bool, headers: &HeaderMap) -> axum::response::Response {
    if list {
        native_json(
            StatusCode::OK,
            json!({"path": path, "entries": [], "error": UNCONFIGURED}),
            headers,
        )
    } else {
        super::error_response(StatusCode::NOT_FOUND, UNCONFIGURED, headers)
    }
}

#[cfg(target_os = "linux")]
#[path = "factory-mastra-api-workspace-native-fs.rs"]
mod native;
#[cfg(target_os = "linux")]
pub(super) use super::registrations::discovery;
#[cfg(target_os = "linux")]
pub(super) use native::detail;
#[cfg(target_os = "linux")]
use native::execute;
#[cfg(target_os = "linux")]
pub(super) use native::failure;

#[cfg(not(target_os = "linux"))]
async fn execute(
    _: &ProjectReads,
    _: &RequestAuth,
    _: &str,
    command: Command,
    headers: &HeaderMap,
) -> axum::response::Response {
    missing(
        &command.path,
        matches!(command.operation, Operation::Read(ReadOperation::List(_))),
        headers,
    )
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn discovery(
    _: &ProjectReads,
    _: &RequestAuth,
    headers: &HeaderMap,
) -> axum::response::Response {
    native_json(StatusCode::OK, json!({"workspaces": []}), headers)
}

#[cfg(not(target_os = "linux"))]
pub(super) async fn detail(
    _: &ProjectReads,
    _: &RequestAuth,
    _: &str,
    headers: &HeaderMap,
) -> axum::response::Response {
    not_configured(headers)
}

fn not_configured(headers: &HeaderMap) -> axum::response::Response {
    native_json(
        StatusCode::OK,
        json!({"isWorkspaceConfigured": false}),
        headers,
    )
}
