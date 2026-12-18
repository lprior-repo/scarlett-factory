use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, SecondsFormat, Utc};
use dev::session_runtime::workspace_fs::{Checkout, FsError, WorkspacePath};
use rustix::io::Errno;

use super::super::registrations;
use super::{
    Command, Encoding, HeaderMap, Operation, ProjectReads, ReadOperation, RequestAuth, StatusCode,
    Value, json, missing, native_json, not_configured,
};

pub(in super::super) async fn detail(storage: &ProjectReads, auth: &RequestAuth, id: &str, headers: &HeaderMap) -> axum::response::Response {
    match registrations::read(storage, auth, id, super::super::workspace_skills::configured).await {
        Ok(Some(skills)) => native_json(StatusCode::OK, registrations::info(id, true, storage.bm25_search, skills), headers),
        Ok(None) => not_configured(headers),
        Err(cause) => registrations::unavailable(headers, cause),
    }
}

pub(super) async fn execute(storage: &ProjectReads, auth: &RequestAuth, id: &str, command: Command, headers: &HeaderMap) -> axum::response::Response {
    let Operation::Read(operation) = command.operation else { return missing(&command, headers) };
    let worker_path = command.path.clone();
    match registrations::read(storage, auth, id, move |checkout| perform(checkout, &worker_path, operation)).await {
        Ok(Some(Ok(value))) => native_json(StatusCode::OK, value, headers),
        Ok(Some(Err(cause))) => failure(cause, &command.path, headers),
        Ok(None) => missing(&command, headers),
        Err(cause) => registrations::unavailable(headers, cause),
    }
}

fn perform(checkout: &Checkout, raw_path: &str, operation: ReadOperation) -> Result<Value, FsError> {
    let path = checkout.resolve_path(raw_path)?;
    match operation {
        ReadOperation::Read(encoding) => {
            let bytes = checkout.read(&path)?;
            let content = match encoding {
                Encoding::Utf8 => String::from_utf8_lossy(&bytes).into_owned(),
                Encoding::Base64 => STANDARD.encode(bytes),
            };
            Ok(json!({"path": raw_path, "content": content, "type": "file"}))
        }
        ReadOperation::List(recursive) => {
            let entries: Vec<_> = checkout.list(&path, recursive)?.into_iter()
                .map(|entry| json!({"name": entry.name, "type": entry.kind.wire()})).collect();
            Ok(json!({"path": raw_path, "entries": entries}))
        }
        ReadOperation::Stat => stat(checkout, &path),
    }
}

fn stat(checkout: &Checkout, path: &WorkspacePath) -> Result<Value, FsError> {
    let stat = checkout.stat(path)?;
    let mut data = json!({"path": path.absolute(), "type": stat.kind.wire(), "size": stat.size});
    if let Some(modified) = DateTime::<Utc>::from_timestamp(stat.modified_seconds, 0) {
        data["modifiedAt"] = json!(modified.to_rfc3339_opts(SecondsFormat::Millis, true));
    }
    Ok(data)
}

pub(in super::super) fn failure(cause: FsError, path: &str, headers: &HeaderMap) -> axum::response::Response {
    let (status, message) = match cause {
        FsError::Unsafe | FsError::System(Errno::LOOP | Errno::XDEV) => (StatusCode::BAD_REQUEST, "Unsafe workspace path or file type".to_owned()),
        FsError::Limit => (StatusCode::PAYLOAD_TOO_LARGE, cause.to_string()),
        FsError::System(Errno::NOENT) => (StatusCode::NOT_FOUND, format!("Path \"{path}\" not found")),
        FsError::Changed | FsError::System(Errno::EXIST | Errno::NOTEMPTY | Errno::NOTDIR | Errno::ISDIR | Errno::AGAIN) => (StatusCode::CONFLICT, "Workspace path conflicts with existing contents".to_owned()),
        FsError::System(Errno::ACCESS | Errno::PERM | Errno::ROFS) => (StatusCode::FORBIDDEN, "Workspace path is not accessible".to_owned()),
        other => {
            tracing::warn!(error = %other, "workspace filesystem operation failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "Workspace filesystem operation failed".to_owned())
        }
    };
    error(status, message, headers)
}

fn error(status: StatusCode, message: impl Into<String>, headers: &HeaderMap) -> axum::response::Response {
    native_json(status, json!({"error": message.into()}), headers)
}
