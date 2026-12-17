use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use chrono::{DateTime, SecondsFormat, Utc};
use dev::session_runtime::workspace_fs::{Checkout, FsError, MAX_FILE_BYTES, WorkspacePath};
use rustix::io::Errno;
use tokio::sync::Semaphore;

use super::super::registrations;
use super::{Command, Encoding, HeaderMap, Operation, ProjectReads, RequestAuth, StatusCode, Value, json, missing, native_json, not_configured};

pub(in super::super) static IO_SLOTS: Semaphore = Semaphore::const_new(8);

pub(in super::super) use registrations::discovery;

pub(in super::super) async fn detail(storage: &ProjectReads, auth: &RequestAuth, id: &str, headers: &HeaderMap) -> axum::response::Response {
    if storage.sessions.registered_workspace(id).is_none() {
        return not_configured(headers);
    }
    let Ok(slot) = IO_SLOTS.try_acquire() else { return busy(headers) };
    let Some(lease) = (match registrations::authorized(storage, auth, id).await {
        Ok(authorized) => authorized,
        Err(cause) => return registrations::unavailable(headers, cause),
    }) else {
        return not_configured(headers);
    };
    match tokio::task::spawn_blocking(move || {
        let _slot = slot;
        lease.with_checkout(|_| ()).is_some()
    }).await {
        Ok(true) => native_json(StatusCode::OK, registrations::info(id, true), headers),
        Ok(false) => not_configured(headers),
        Err(_) => worker_failed(headers),
    }
}

pub(super) async fn execute(storage: &ProjectReads, auth: &RequestAuth, id: &str, command: Command, headers: &HeaderMap) -> axum::response::Response {
    if storage.sessions.registered_workspace(id).is_none() {
        return missing(&command, headers);
    }
    let Ok(slot) = IO_SLOTS.try_acquire() else { return busy(headers) };
    let authorized = registrations::authorized(storage, auth, id).await;
    let lease = match authorized {
        Ok(Some(authorized)) => authorized,
        Ok(None) => return missing(&command, headers),
        Err(cause) => return registrations::unavailable(headers, cause),
    };
    let result = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        let result = lease.with_checkout(|checkout| perform(checkout, &command));
        (command, result)
    }).await;
    match result {
        Ok((_, Some(Ok(value)))) => native_json(StatusCode::OK, value, headers),
        Ok((command, Some(Err(cause)))) => failure(cause, &command.path, headers),
        Ok((command, None)) => missing(&command, headers),
        Err(_) => worker_failed(headers),
    }
}

fn perform(checkout: &Checkout, command: &Command) -> Result<Value, FsError> {
    let path = checkout.resolve_path(&command.path)?;
    let success = || json!({"success": true, "path": command.path});
    match &command.operation {
        Operation::Read(encoding) => {
            let bytes = checkout.read(&path)?;
            let content = match encoding {
                Encoding::Utf8 => String::from_utf8_lossy(&bytes).into_owned(),
                Encoding::Base64 => STANDARD.encode(bytes),
            };
            Ok(json!({"path": command.path, "content": content, "type": "file"}))
        }
        Operation::List(recursive) => {
            let entries: Vec<_> = checkout.list(&path, *recursive)?.into_iter()
                .map(|entry| json!({"name": entry.name, "type": entry.kind.wire()})).collect();
            Ok(json!({"path": command.path, "entries": entries}))
        }
        Operation::Stat => stat(checkout, &path),
        Operation::Delete { recursive, force } => {
            checkout.delete(&path, *recursive, *force)?;
            Ok(success())
        }
        Operation::Mkdir(recursive) => {
            checkout.mkdir(&path, *recursive)?;
            Ok(success())
        }
        Operation::Write { content, encoding: Encoding::Utf8, recursive } => {
            checkout.write(&path, content.as_bytes(), *recursive)?;
            Ok(success())
        }
        Operation::Write { content, encoding: Encoding::Base64, recursive } => {
            let bytes = decode_base64(content)?;
            checkout.write(&path, &bytes, *recursive)?;
            Ok(success())
        }
    }
}

fn decode_base64(content: &str) -> Result<Vec<u8>, FsError> {
    if content.len() > MAX_FILE_BYTES.div_ceil(3) * 4 {
        return Err(FsError::Limit);
    }
    let decoder = if content.ends_with('=') { STANDARD } else { STANDARD_NO_PAD };
    decoder.decode(content).map_err(|_| FsError::InvalidEncoding)
}

fn stat(checkout: &Checkout, path: &WorkspacePath) -> Result<Value, FsError> {
    let stat = checkout.stat(path)?;
    let mut data = json!({"path": path.absolute(), "type": stat.kind.wire(), "size": stat.size});
    if let Some(modified) = DateTime::<Utc>::from_timestamp(stat.modified_seconds, 0) {
        data["modifiedAt"] = json!(modified.to_rfc3339_opts(SecondsFormat::Millis, true));
    }
    Ok(data)
}

fn failure(cause: FsError, path: &str, headers: &HeaderMap) -> axum::response::Response {
    let (status, message) = match cause {
        FsError::Unsafe | FsError::System(Errno::LOOP | Errno::XDEV) => (StatusCode::BAD_REQUEST, "Unsafe workspace path or file type".to_owned()),
        FsError::InvalidEncoding => (StatusCode::BAD_REQUEST, "Invalid base64 content".to_owned()),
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

fn busy(headers: &HeaderMap) -> axum::response::Response {
    error(StatusCode::SERVICE_UNAVAILABLE, "Workspace filesystem is busy", headers)
}

fn worker_failed(headers: &HeaderMap) -> axum::response::Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, "Workspace filesystem worker failed", headers)
}

fn error(status: StatusCode, message: impl Into<String>, headers: &HeaderMap) -> axum::response::Response {
    native_json(status, json!({"error": message.into()}), headers)
}
