use super::{ProjectReads, Request, Response, StatusCode, Value, json, native_json, not_found};
use crate::units::parity::mastra::stored_scope::StoredScope;

fn valid_path(path: &str) -> bool {
    let artifacts_plan = path
        .strip_prefix(".artifacts/plans/")
        .is_some_and(|name| !name.contains('/'));
    let older_plan = path.starts_with(".legacycode/plans/");
    let scarlett_plan = path.starts_with(".scarlettcode/plans/");
    let earlier_plan = path.starts_with(".mastracode/plans/");
    (artifacts_plan || older_plan || scarlett_plan || earlier_plan)
        && path.ends_with(".md")
        && !path.contains(['\\', '\0'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub(super) async fn read(
    storage: &ProjectReads,
    scope: &StoredScope,
    agent: &Value,
    path: String,
    request: Request,
) -> Response {
    let capable = agent
        .get("tools")
        .and_then(Value::as_object)
        .is_some_and(|tools| {
            tools
                .values()
                .any(|tool| tool.get("id").and_then(Value::as_str) == Some("submit_plan"))
        });
    if !capable {
        return not_found("Plan capability not found".to_owned(), &request);
    }
    if !valid_path(&path) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid plan path"}),
            request.headers(),
        );
    }
    #[cfg(target_os = "linux")]
    if let Some(workspace) = agent.get("workspace")
        && workspace["type"] == "id"
        && let Some(id) = workspace["workspaceId"].as_str()
    {
        return read_checkout(storage, scope, id, path, request).await;
    }
    not_found("No workspace filesystem configured".to_owned(), &request)
}

#[cfg(target_os = "linux")]
async fn read_checkout(
    storage: &ProjectReads,
    scope: &StoredScope,
    id: &str,
    path: String,
    request: Request,
) -> Response {
    use crate::units::{
        factory_request_auth::{RequestAuthError, resolve_request_auth},
        factory_scarlett_api_workspaces::registrations,
    };
    use rustix::io::Errno;
    use scarlett_runtime::session_runtime::workspace_fs::FsError;

    let headers = request.headers();
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(RequestAuthError::AuthRequired) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                headers,
            );
        }
        Err(RequestAuthError::OrgRequired) => {
            return native_json(
                StatusCode::FORBIDDEN,
                json!({"error":"Organization required"}),
                headers,
            );
        }
    };
    let result = registrations::read_scoped(storage, &auth, scope, id, move |checkout| {
        let bytes = checkout
            .resolve_path(&path)
            .and_then(|file| checkout.read_bounded(&file, 1_048_576));
        (path, bytes)
    })
    .await;
    let (path, bytes) = match result {
        Ok(Some(value)) => value,
        Ok(None) => return not_found("No workspace filesystem configured".to_owned(), &request),
        Err(cause) => return registrations::unavailable(headers, cause),
    };
    let (status, message) = match bytes {
        Ok(bytes) => {
            let content = String::from_utf8_lossy(&bytes);
            return native_json(
                StatusCode::OK,
                json!({"path":path,"content":content}),
                headers,
            );
        }
        Err(FsError::System(Errno::NOENT | Errno::NOTDIR)) => {
            return not_found(format!("Plan file \"{path}\" not found"), &request);
        }
        Err(
            FsError::Unsafe
            | FsError::System(Errno::LOOP | Errno::XDEV | Errno::ACCESS | Errno::PERM),
        ) => (StatusCode::FORBIDDEN, "Plan path is not accessible"),
        Err(FsError::Limit) => (StatusCode::PAYLOAD_TOO_LARGE, "Plan file is too large"),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error reading submitted plan",
        ),
    };
    native_json(status, json!({"error":message}), headers)
}
