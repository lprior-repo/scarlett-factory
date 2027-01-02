use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::super::{Original, ProjectReads, factory_js_text};
use super::installation_store::{RegisterDirectError, register_direct};
use super::projects::list_projects;
use super::result::{StatusResponse, fetch_failure};
use super::{LOCAL, error, respond, tenant_refusal};

const BODY_LIMIT: usize = 4_718_592;

pub(in crate::units) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return crate::units::route_registry_api::fallback(State(original), request).await;
    }
    if let Some(refusal) = tenant_refusal(&request) {
        return respond(refusal, request.headers());
    }
    let gitlab = match storage.live_gitlab(LOCAL).await {
        Ok(Some(client)) => client,
        Ok(None) => return crate::units::route_registry_api::fallback(State(original), request).await,
        Err(cause) => return respond(super::store_failure("GitLab credential lookup", &cause), request.headers()),
    };
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return respond(
            error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large"),
            &parts.headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let body = serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text));
    let source_id = body
        .as_ref()
        .ok()
        .and_then(|body| body.get("sourceId"))
        .and_then(Value::as_str)
        .map(|id| id.trim_matches(factory_js_text::is_whitespace));
    let Some(source_id) = source_id.filter(|id| !id.is_empty()) else {
        return respond(
            error(StatusCode::BAD_REQUEST, "invalid_gitlab_source"),
            &parts.headers,
        );
    };
    let projects = match list_projects(&gitlab).await {
        Ok(projects) => projects,
        Err(error) => return respond(error.into_response(), &parts.headers),
    };
    let Some(mut project) = projects.take_project(source_id) else {
        return respond(
            error(StatusCode::NOT_FOUND, "gitlab_project_not_found"),
            &parts.headers,
        );
    };
    let label = project
        .get("accountLabel")
        .and_then(Value::as_str)
        .unwrap_or("GitLab");
    let status =
        match register_direct(&storage.pool, LOCAL, LOCAL, &gitlab, label).await {
            Ok(id) => {
                project["installationStorageId"] = Value::String(id);
                StatusResponse {
                    status: StatusCode::OK,
                    body: json!({"project": project}),
                }
            }
            Err(RegisterDirectError::Host(message)) => fetch_failure(message),
            Err(RegisterDirectError::Sql(error)) => fetch_failure(error.to_string()),
        };
    respond(status, &parts.headers)
}
