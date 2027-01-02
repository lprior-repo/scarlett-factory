use super::super::registrations;
use super::{HeaderMap, ProjectReads, RequestAuth, StatusCode, native_json, not_configured};
use rustix::io::Errno;
use scarlett_runtime::session_runtime::workspace_fs::FsError;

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
