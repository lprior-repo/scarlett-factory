use base64::engine::{
    DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose::STANDARD,
};
use base64::{Engine, alphabet};
use chrono::{DateTime, SecondsFormat, Utc};
use rustix::io::Errno;
use scarlett_runtime::session_runtime::workspace_fs::{
    Checkout, FsError, WorkspacePath, WorkspaceWriter,
};

use super::super::registrations;
use super::{
    Command, Encoding, HeaderMap, Mutation, Operation, ProjectReads, ReadOperation, RequestAuth,
    StatusCode, Value, json, missing, native_json, not_configured,
};

pub(in super::super) async fn detail(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    headers: &HeaderMap,
) -> axum::response::Response {
    let Some(entry) = storage.sessions.registered_workspace(id) else {
        return not_configured(headers);
    };
    let read_only = !entry.can_write(&auth.user_id);
    match registrations::read_entry(
        storage,
        auth,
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
        Ok(None) => not_configured(headers),
        Err(cause) => registrations::unavailable(headers, cause),
    }
}

pub(super) async fn execute(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    command: Command,
    headers: &HeaderMap,
) -> axum::response::Response {
    let list = matches!(command.operation, Operation::Read(ReadOperation::List(_)));
    let Some(entry) = storage.sessions.registered_workspace(id) else {
        return missing(&command.path, list, headers);
    };
    let worker_path = command.path.clone();
    let result = match command.operation {
        Operation::Read(operation) => {
            registrations::read_entry(storage, auth, entry, move |checkout| {
                perform(checkout, &worker_path, operation)
            })
            .await
        }
        Operation::Mutation(_) if !entry.can_write(&auth.user_id) => {
            registrations::read_entry(storage, auth, entry, |_| Err(FsError::System(Errno::ROFS)))
                .await
        }
        Operation::Mutation(mutation) => {
            entry
                .run_mutation(
                    &storage.pool,
                    storage.integrations,
                    &auth.org_id,
                    &auth.user_id,
                    move |writer| mutate(writer, &worker_path, mutation),
                )
                .await
        }
    };
    match result {
        Ok(Some(Ok(value))) => native_json(StatusCode::OK, value, headers),
        Ok(Some(Err(cause))) => failure(cause, &command.path, headers),
        Ok(None) => missing(&command.path, list, headers),
        Err(cause) => registrations::unavailable(headers, cause),
    }
}

fn decode_content(content: String) -> Result<Vec<u8>, FsError> {
    const DECODER: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let mut bytes = content.into_bytes();
    bytes.retain_mut(|byte| {
        match *byte {
            b'-' => *byte = b'+',
            b'_' => *byte = b'/',
            _ if byte.is_ascii_whitespace() => return false,
            _ => (),
        }
        true
    });
    DECODER
        .decode(bytes)
        .map_err(|_| FsError::System(Errno::ILSEQ))
}

fn mutate(writer: WorkspaceWriter<'_>, path: &str, mutation: Mutation) -> Result<Value, FsError> {
    match mutation {
        Mutation::Write {
            content,
            encoding,
            recursive,
        } => {
            let bytes = match encoding {
                Encoding::Utf8 => content.into_bytes(),
                Encoding::Base64 => decode_content(content)?,
            };
            writer.write_file(path, &bytes, recursive)?;
        }
        Mutation::Mkdir { recursive } => writer.mkdir(path, recursive)?,
        Mutation::Delete { recursive, force } => writer.delete(path, recursive, force)?,
    }
    Ok(json!({"success":true, "path":path}))
}

fn perform(
    checkout: &Checkout,
    raw_path: &str,
    operation: ReadOperation,
) -> Result<Value, FsError> {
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
            let entries: Vec<_> = checkout
                .list(&path, recursive)?
                .into_iter()
                .map(|entry| json!({"name": entry.name, "type": entry.kind.wire()}))
                .collect();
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
