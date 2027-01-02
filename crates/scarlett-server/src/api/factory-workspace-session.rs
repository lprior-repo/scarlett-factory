use std::sync::Arc;

use axum::{extract::Request, http::StatusCode, response::Response};
use scarlett_runtime::session_runtime::{
    workspace_fs::Checkout, workspace_registration::WorkspaceRegistration,
    workspace_scope::WorkspaceScope,
};
use serde_json::Value;

use super::{json_response, query_value, response_error};
use crate::units::{
    ProjectReads, factory_request_auth::resolve_request_auth,
    factory_scarlett_api_workspaces::registrations,
};

#[path = "factory-workspace-changes.rs"]
mod changes;
pub(crate) use changes::parse_numstat;
#[path = "factory-workspace-rendered.rs"]
mod rendered;
#[path = "factory-workspace-tree.rs"]
mod tree;

type ResultBody = Result<Value, (StatusCode, String)>;

enum Operation {
    Tree(String),
    Files,
    File(String),
    Rendered(String),
    Changes(Option<String>),
}

impl Operation {
    fn parse(request: &Request) -> Result<Self, Response> {
        let required = |key| {
            query_value(request, key).ok_or_else(|| {
                response_error(
                    StatusCode::BAD_REQUEST,
                    format!("Missing required query param: {key}"),
                    request,
                )
            })
        };
        match request.uri().path() {
            "/web/workspace/tree" => {
                Ok(Self::Tree(query_value(request, "path").unwrap_or_default()))
            }
            "/web/workspace/files" => Ok(Self::Files),
            "/web/workspace/file" => Ok(Self::File(required("path")?)),
            "/web/workspace/rendered/list" => Ok(Self::Rendered(required("root")?)),
            "/web/workspace/changes" => Ok(Self::Changes(None)),
            "/web/workspace/changes/patches" => {
                let scope = query_value(request, "scope").unwrap_or_else(|| "branch".into());
                if !matches!(scope.as_str(), "branch" | "uncommitted") {
                    return Err(response_error(
                        StatusCode::BAD_REQUEST,
                        "scope must be branch or uncommitted",
                        request,
                    ));
                }
                Ok(Self::Changes(Some(scope)))
            }
            _ => Err(response_error(
                StatusCode::NOT_FOUND,
                "Route not found",
                request,
            )),
        }
    }

    fn inspect(self, checkout: &Checkout, workspace: &str, branch: &str) -> ResultBody {
        match self {
            Self::Tree(path) => tree::inspect(checkout, workspace, Some(&path)),
            Self::Files => tree::inspect(checkout, workspace, None),
            Self::File(path) => rendered::file(checkout, workspace, &path),
            Self::Rendered(root) => rendered::rendered(checkout, workspace, &root),
            Self::Changes(scope) => changes::inspect(checkout, workspace, scope.as_deref(), branch),
        }
    }
}

pub(super) async fn handle(
    storage: &ProjectReads,
    entry: Option<Arc<WorkspaceRegistration>>,
    workspace: String,
    request: Request,
) -> Response {
    let operation = match Operation::parse(&request) {
        Ok(operation) => operation,
        Err(response) => return response,
    };
    let Ok(auth) = resolve_request_auth(&request) else {
        return response_error(StatusCode::UNAUTHORIZED, "unauthorized", &request);
    };
    let Some(entry) = entry else {
        return match operation {
            Operation::Changes(scope) => {
                json_response(changes::unavailable(&workspace, scope.as_deref()), &request)
            }
            _ => response_error(
                StatusCode::FORBIDDEN,
                "Session workspace is not available",
                &request,
            ),
        };
    };
    let branch = if matches!(&operation, Operation::Changes(scope) if scope.as_deref() != Some("uncommitted"))
    {
        let result = sqlx::query_scalar::<_, String>("SELECT base_branch FROM source_control_sessions WHERE id = $1::uuid AND session_id = $2 AND org_id = $3 AND (visibility IS DISTINCT FROM 'private' OR user_id = $4)")
            .bind(entry.binding().row_id.to_string()).bind(&workspace).bind(&auth.org_id).bind(&auth.user_id).fetch_optional(&storage.pool).await;
        match result {
            Ok(Some(branch)) => branch,
            Ok(None) => {
                return response_error(
                    StatusCode::FORBIDDEN,
                    "Session workspace is not available",
                    &request,
                );
            }
            Err(error) => return registrations::unavailable(request.headers(), error.into()),
        }
    } else {
        String::new()
    };
    let scope = WorkspaceScope::new(&auth.org_id, entry.binding().project_id, &auth.user_id);
    match registrations::read_entry(storage, &scope, entry, move |checkout| {
        operation.inspect(checkout, &workspace, &branch)
    })
    .await
    {
        Ok(Some(Ok(body))) => json_response(body, &request),
        Ok(Some(Err((status, message)))) => response_error(status, message, &request),
        Ok(None) => response_error(
            StatusCode::FORBIDDEN,
            "Session workspace is not available",
            &request,
        ),
        Err(error) => registrations::unavailable(request.headers(), error),
    }
}
