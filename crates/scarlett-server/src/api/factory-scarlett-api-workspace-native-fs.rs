use super::super::registrations;
use super::super::{
    Request, body_json, error_parts, invalid_body, invalid_query_parts, missing_query_issue,
    ok_parts,
};
use super::{ProjectReads, RequestAuth, StatusCode, native_json};
use axum::http::HeaderMap;
use base64::Engine as _;
use rustix::io::Errno;
use scarlett_runtime::session_runtime::workspace_fs::{
    EntryKind, FsError, WorkspacePath, WorkspaceWriter,
};
use serde_json::{Value, json};

pub(in super::super) async fn handle(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    route: &str,
    request: Request,
) -> axum::response::Response {
    let method = request.method().clone();
    match (method.as_str(), route) {
        ("GET", "fs/read") => read(storage, auth, id, request).await,
        ("GET", "fs/list") => list(storage, auth, id, request).await,
        ("GET", "fs/stat") => stat(storage, auth, id, request).await,
        ("POST", "fs/write") => write(storage, auth, id, request).await,
        ("POST", "fs/mkdir") => mkdir(storage, auth, id, request).await,
        ("DELETE", "fs/delete") => delete(storage, auth, id, request).await,
        ("POST", "index") => index(storage, auth, id, request).await,
        _ => super::super::error(StatusCode::NOT_FOUND, "Not found", &request),
    }
}

fn query(
    parts: &axum::http::request::Parts,
    names: &[&str],
) -> (indexmap::IndexMap<String, Vec<String>>, Vec<Value>) {
    let values: indexmap::IndexMap<String, Vec<String>> =
        crate::units::factory_hono_query::project(parts.uri.query(), names)
            .into_iter()
            .map(|(name, values)| (name.to_owned(), values))
            .collect();
    let mut issues = Vec::new();
    for name in names {
        if values.get(*name).is_some_and(|values| values.len() != 1) {
            issues.push(json!({"field":name,"message":format!("Invalid input: expected string, received array")}));
        }
    }
    (values, issues)
}

fn required_path(
    parts: &axum::http::request::Parts,
    names: &[&str],
) -> Result<(String, indexmap::IndexMap<String, Vec<String>>), axum::response::Response> {
    let (values, mut issues) = query(parts, names);
    let path = match values.get("path").map(Vec::as_slice) {
        Some([path]) => path.clone(),
        Some(_) => String::new(),
        None => {
            issues.push(missing_query_issue("path"));
            String::new()
        }
    };
    if !issues.is_empty() {
        return Err(invalid_query_parts(parts, issues));
    }
    if path.is_empty() {
        return Err(error_parts(
            parts,
            StatusCode::BAD_REQUEST,
            "Path is required",
        ));
    }
    Ok((path, values))
}

fn boolean(
    value: Option<&Vec<String>>,
    field: &str,
    default: bool,
    issues: &mut Vec<Value>,
) -> bool {
    match value.map(Vec::as_slice) {
        None => default,
        Some([value]) if value == "true" => true,
        Some([value]) if value == "false" => false,
        Some([_]) => {
            issues.push(
                json!({"field":field,"message":"Invalid input: expected boolean, received string"}),
            );
            default
        }
        Some(_) => {
            issues.push(
                json!({"field":field,"message":"Invalid input: expected boolean, received array"}),
            );
            default
        }
    }
}

fn body_boolean(
    value: Option<&Value>,
    field: &str,
    default: bool,
    issues: &mut Vec<Value>,
) -> bool {
    match value {
        None => default,
        Some(Value::Bool(value)) => *value,
        Some(Value::String(value)) if value == "true" => true,
        Some(Value::String(value)) if value == "false" => false,
        Some(Value::String(_)) => {
            issues.push(
                json!({"field":field,"message":"Invalid input: expected boolean, received string"}),
            );
            default
        }
        Some(value) => {
            issues.push(json!({"field":field,"message":format!("Invalid input: expected boolean, received {}", super::super::received_type(Some(value)))}));
            default
        }
    }
}

fn body_string<'a>(body: &'a Value, field: &str, issues: &mut Vec<Value>) -> &'a str {
    match body.get(field) {
        Some(Value::String(value)) => value,
        value => {
            issues.push(json!({"field":field,"message":format!("Invalid input: expected string, received {}", super::super::received_type(value))}));
            ""
        }
    }
}

fn missing_workspace(parts: &axum::http::request::Parts, index: bool) -> axum::response::Response {
    error_parts(
        parts,
        StatusCode::NOT_FOUND,
        if index {
            "No workspace configured"
        } else {
            "No workspace filesystem configured"
        },
    )
}

async fn read(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
) -> axum::response::Response {
    let (parts, _) = request.into_parts();
    let (raw, values) = match required_path(&parts, &["path", "encoding"]) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let encoding = values
        .get("encoding")
        .and_then(|values| values.first())
        .map_or("utf-8", String::as_str);
    if !matches!(encoding, "utf-8" | "base64") {
        return invalid_query_parts(
            &parts,
            vec![
                json!({"field":"encoding","message":format!("Invalid option: expected one of \"utf-8\"|\"base64\"")}),
            ],
        );
    }
    let inner = raw.clone();
    let outcome = registrations::read(storage, auth, id, move |checkout| {
        let path = checkout.resolve_path(&inner)?;
        checkout.read(&path)
    })
    .await;
    match outcome {
        Ok(Some(Ok(content))) => {
            let content = if encoding == "base64" {
                base64::engine::general_purpose::STANDARD.encode(content)
            } else {
                String::from_utf8_lossy(&content).into_owned()
            };
            ok_parts(json!({"path":raw,"content":content,"type":"file"}), &parts)
        }
        Ok(Some(Err(cause))) => failure(cause, &raw, &parts.headers),
        Ok(None) => missing_workspace(&parts, false),
        Err(cause) => registrations::unavailable(&parts.headers, cause),
    }
}

async fn list(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
) -> axum::response::Response {
    let (parts, _) = request.into_parts();
    let (raw, values) = match required_path(&parts, &["path", "recursive"]) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut issues = Vec::new();
    let recursive = boolean(values.get("recursive"), "recursive", false, &mut issues);
    if !issues.is_empty() {
        return invalid_query_parts(&parts, issues);
    }
    let inner = raw.clone();
    let outcome = registrations::read(storage, auth, id, move |checkout| {
        let path = checkout.resolve_path(&inner)?;
        let entries = checkout.list(&path, recursive)?;
        entries
            .into_iter()
            .map(|entry| {
                let size = if entry.kind == EntryKind::File {
                    let child = WorkspacePath::parse(&format!("{}/{}", path.as_str(), entry.name))?;
                    Some(checkout.stat(&child)?.size)
                } else {
                    None
                };
                Ok((entry, size))
            })
            .collect::<Result<Vec<_>, FsError>>()
    })
    .await;
    match outcome {
        Ok(Some(Ok(entries))) => ok_parts(
            json!({
                "path":raw,
                "entries":entries.into_iter().map(|(entry, size)| {
                    let mut value = json!({"name":entry.name,"type":entry.kind.wire()});
                    if let Some(size) = size { value["size"] = json!(size); }
                    value
                }).collect::<Vec<_>>()
            }),
            &parts,
        ),
        Ok(Some(Err(cause))) => failure(cause, &raw, &parts.headers),
        Ok(None) => ok_parts(
            json!({"path":raw,"entries":[],"error":"No workspace filesystem configured"}),
            &parts,
        ),
        Err(cause) => registrations::unavailable(&parts.headers, cause),
    }
}

async fn stat(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
) -> axum::response::Response {
    let (parts, _) = request.into_parts();
    let (raw, _) = match required_path(&parts, &["path"]) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let inner = raw.clone();
    let outcome = registrations::read(storage, auth, id, move |checkout| {
        let path = checkout.resolve_path(&inner)?;
        checkout.stat(&path).map(|stat| (path, stat))
    })
    .await;
    match outcome {
        Ok(Some(Ok((path, stat)))) => {
            let modified = chrono::DateTime::from_timestamp(stat.modified_seconds, 0)
                .map(|date| date.format("%Y-%m-%dT%H:%M:%S.000Z").to_string());
            let mut body = json!({"path":path.as_str(),"type":stat.kind.wire()});
            if stat.kind == EntryKind::File {
                body["size"] = json!(stat.size);
            }
            if let Some(modified) = modified {
                body["modifiedAt"] = json!(modified);
            }
            ok_parts(body, &parts)
        }
        Ok(Some(Err(cause))) => failure(cause, &raw, &parts.headers),
        Ok(None) => missing_workspace(&parts, false),
        Err(cause) => registrations::unavailable(&parts.headers, cause),
    }
}

async fn mutation(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    parts: &axum::http::request::Parts,
    operation: impl FnOnce(WorkspaceWriter<'_>) -> Result<Value, FsError> + Send + 'static,
) -> axum::response::Response {
    let Some(scope) = auth.workspace_scope() else {
        return missing_workspace(parts, false);
    };
    let Some(entry) = storage.sessions.registered_workspace(id, &scope) else {
        return missing_workspace(parts, false);
    };
    match registrations::read_entry(storage, &scope, entry.clone(), |_| ()).await {
        Ok(Some(())) => {}
        Ok(None) => return missing_workspace(parts, false),
        Err(cause) => return registrations::unavailable(&parts.headers, cause),
    }
    if !entry.can_write(&auth.user_id) {
        return error_parts(
            parts,
            StatusCode::FORBIDDEN,
            "Workspace is in read-only mode",
        );
    }
    match entry
        .run_mutation(&storage.pool, storage.integrations, &scope, operation)
        .await
    {
        Ok(Some(Ok(body))) => ok_parts(body, parts),
        Ok(Some(Err(cause))) => failure(cause, "", &parts.headers),
        Ok(None) => missing_workspace(parts, false),
        Err(cause) => registrations::unavailable(&parts.headers, cause),
    }
}

async fn write(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
) -> axum::response::Response {
    let (parts, body) = match body_json(request).await {
        Ok(value) => value,
        Err((parts, StatusCode::PAYLOAD_TOO_LARGE)) => {
            return error_parts(
                &parts,
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body is too large",
            );
        }
        Err((parts, _)) => {
            return invalid_body(
                &parts,
                vec![json!({"field":"body","message":"Invalid JSON"})],
            );
        }
    };
    let mut issues = Vec::new();
    let raw = body_string(&body, "path", &mut issues).to_owned();
    let content = body_string(&body, "content", &mut issues).to_owned();
    let encoding = match body.get("encoding") {
        None => "utf-8",
        Some(Value::String(value)) => value.as_str(),
        Some(value) => {
            issues.push(json!({"field":"encoding","message":format!("Invalid input: expected string, received {}", super::super::received_type(Some(value)))}));
            "utf-8"
        }
    };
    if !matches!(encoding, "utf-8" | "base64") {
        issues.push(json!({"field":"encoding","message":"Invalid option: expected one of \"utf-8\"|\"base64\""}));
    }
    let recursive = body_boolean(body.get("recursive"), "recursive", true, &mut issues);
    if !issues.is_empty() {
        return invalid_body(&parts, issues);
    }
    if raw.is_empty() {
        return error_parts(
            &parts,
            StatusCode::BAD_REQUEST,
            "Path and content are required",
        );
    }
    let bytes = if encoding == "base64" {
        match base64::engine::general_purpose::STANDARD.decode(content.as_bytes()) {
            Ok(bytes) => bytes,
            Err(_) => {
                return error_parts(&parts, StatusCode::BAD_REQUEST, "Invalid base64 content");
            }
        }
    } else {
        content.into_bytes()
    };
    mutation(storage, auth, id, &parts, move |writer| {
        writer.write_file(&raw, &bytes, recursive)?;
        Ok(json!({"success":true,"path":raw}))
    })
    .await
}

async fn mkdir(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
) -> axum::response::Response {
    let (parts, body) = match body_json(request).await {
        Ok(value) => value,
        Err((parts, StatusCode::PAYLOAD_TOO_LARGE)) => {
            return error_parts(
                &parts,
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body is too large",
            );
        }
        Err((parts, _)) => {
            return invalid_body(
                &parts,
                vec![json!({"field":"body","message":"Invalid JSON"})],
            );
        }
    };
    let mut issues = Vec::new();
    let raw = body_string(&body, "path", &mut issues).to_owned();
    let recursive = body_boolean(body.get("recursive"), "recursive", true, &mut issues);
    if !issues.is_empty() {
        return invalid_body(&parts, issues);
    }
    if raw.is_empty() {
        return error_parts(&parts, StatusCode::BAD_REQUEST, "Path is required");
    }
    mutation(storage, auth, id, &parts, move |writer| {
        writer.mkdir(&raw, recursive)?;
        Ok(json!({"success":true,"path":raw}))
    })
    .await
}

async fn delete(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
) -> axum::response::Response {
    let (parts, _) = request.into_parts();
    let (raw, values) = match required_path(&parts, &["path", "recursive", "force"]) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let mut issues = Vec::new();
    let recursive = boolean(values.get("recursive"), "recursive", false, &mut issues);
    let force = boolean(values.get("force"), "force", false, &mut issues);
    if !issues.is_empty() {
        return invalid_query_parts(&parts, issues);
    }
    mutation(storage, auth, id, &parts, move |writer| {
        writer.delete(&raw, recursive, force)?;
        Ok(json!({"success":true,"path":raw}))
    })
    .await
}

async fn index(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
) -> axum::response::Response {
    let (parts, body) = match body_json(request).await {
        Ok(value) => value,
        Err((parts, StatusCode::PAYLOAD_TOO_LARGE)) => {
            return error_parts(
                &parts,
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body is too large",
            );
        }
        Err((parts, _)) => {
            return invalid_body(
                &parts,
                vec![json!({"field":"body","message":"Invalid JSON"})],
            );
        }
    };
    let mut issues = Vec::new();
    let raw = body_string(&body, "path", &mut issues).to_owned();
    let content = body_string(&body, "content", &mut issues).to_owned();
    if body.get("metadata").is_some_and(|value| !value.is_object()) {
        issues.push(json!({"field":"metadata","message":format!("Invalid input: expected record, received {}", super::super::received_type(body.get("metadata")))}));
    }
    if !issues.is_empty() {
        return invalid_body(&parts, issues);
    }
    if raw.is_empty() {
        return error_parts(
            &parts,
            StatusCode::BAD_REQUEST,
            "Path and content are required",
        );
    }
    if !storage.bm25_search {
        return error_parts(
            &parts,
            StatusCode::BAD_REQUEST,
            "Workspace does not have search configured",
        );
    }
    mutation(storage, auth, id, &parts, move |writer| {
        writer.checkout().index_document(raw.clone(), content)?;
        Ok(json!({"success":true,"path":raw}))
    })
    .await
}

pub(in super::super) async fn detail(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    headers: &HeaderMap,
) -> axum::response::Response {
    let Some(scope) = auth.workspace_scope() else {
        return native_json(
            StatusCode::OK,
            json!({"isWorkspaceConfigured": false}),
            headers,
        );
    };
    let Some(entry) = storage.sessions.registered_workspace(id, &scope) else {
        return native_json(
            StatusCode::OK,
            json!({"isWorkspaceConfigured": false}),
            headers,
        );
    };
    let read_only = !entry.can_write(&auth.user_id);
    match registrations::read_entry(
        storage,
        &scope,
        entry,
        super::super::workspace_skills::configured,
    )
    .await
    {
        Ok(Some(skills)) => native_json(
            StatusCode::OK,
            registrations::info(id, true, storage.bm25_search, skills, read_only),
            headers,
        ),
        Ok(None) => native_json(
            StatusCode::OK,
            json!({"isWorkspaceConfigured": false}),
            headers,
        ),
        Err(cause) => registrations::unavailable(headers, cause),
    }
}

pub(in super::super) fn failure(
    cause: FsError,
    path: &str,
    headers: &HeaderMap,
) -> axum::response::Response {
    let (status, message) = match cause {
        FsError::Unsafe | FsError::System(Errno::LOOP | Errno::XDEV) => (
            StatusCode::BAD_REQUEST,
            "Unsafe workspace path or file type".to_owned(),
        ),
        FsError::Limit => (StatusCode::PAYLOAD_TOO_LARGE, cause.to_string()),
        FsError::System(Errno::NOENT) => {
            (StatusCode::NOT_FOUND, format!("Path \"{path}\" not found"))
        }
        FsError::Changed
        | FsError::System(
            Errno::EXIST | Errno::NOTEMPTY | Errno::NOTDIR | Errno::ISDIR | Errno::AGAIN,
        ) => (
            StatusCode::CONFLICT,
            "Workspace path conflicts with existing contents".to_owned(),
        ),
        FsError::System(Errno::ILSEQ) => {
            (StatusCode::BAD_REQUEST, "Invalid base64 content".to_owned())
        }
        FsError::System(Errno::ROFS) => (
            StatusCode::FORBIDDEN,
            "Workspace is in read-only mode".to_owned(),
        ),
        FsError::System(Errno::ACCESS | Errno::PERM) => (
            StatusCode::FORBIDDEN,
            "Workspace path is not accessible".to_owned(),
        ),
        other => {
            tracing::warn!(error = %other, "workspace filesystem operation failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Workspace filesystem operation failed".to_owned(),
            )
        }
    };
    super::super::error_response(status, message, headers)
}
