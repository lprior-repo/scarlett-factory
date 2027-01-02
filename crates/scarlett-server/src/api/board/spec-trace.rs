use axum::Extension;
use axum::body::to_bytes;
use axum::extract::rejection::{PathRejection, QueryRejection};
use axum::extract::{Path, Query, Request};
use axum::http::StatusCode;
use axum::response::Response;
use scarlett_runtime::pg::clause_contracts::trace::{self, Assessment, RecordError};
use serde::Deserialize;
use serde_json::json;

use super::super::contract::{PrincipalKind, authorize_request};
use super::super::{ProjectReads, native_json};

#[derive(Deserialize)]
pub(super) struct Cursor {
    cursor: Option<String>,
}

pub(super) async fn read(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    query: Result<Query<Cursor>, QueryRejection>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let error = |status, message| native_json(status, json!({"error": message}), &headers);
    let (_, scope) = match authorize_request(&storage.pool, &request).await {
        Ok(pair) => pair,
        Err(cause) => return error(cause.status(), "Project authorization failed"),
    };
    let project = scope.project_id().to_string();
    if !path.is_ok_and(|Path(id)| id.eq_ignore_ascii_case(&project)) {
        return error(StatusCode::NOT_FOUND, "Project not found");
    }
    let Ok(Query(Cursor { cursor })) = query else { return error(StatusCode::BAD_REQUEST, "Invalid cursor") };
    if cursor.as_ref().is_some_and(|value| value.len() > 512) { return error(StatusCode::BAD_REQUEST, "Invalid cursor"); }
    match trace::page(&storage.pool, scope.org_id(), &project, cursor.as_deref()).await {
        Ok(page) => native_json(StatusCode::OK, page, &headers),
        Err(cause) => {
            tracing::warn!(%project, reason = ?cause, "clause trace unavailable");
            error(StatusCode::INTERNAL_SERVER_ERROR, "Could not read clause evidence")
        }
    }
}

pub(super) async fn record(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let error = |status, message: &str| native_json(status, json!({"error": message}), &headers);
    let (principal, scope) = match authorize_request(&storage.pool, &request).await {
        Ok(pair) => pair,
        Err(cause) => return error(cause.status(), "Project authorization failed"),
    };
    let project = scope.project_id().to_string();
    if !path.is_ok_and(|Path(id)| id.eq_ignore_ascii_case(&project)) {
        return error(StatusCode::NOT_FOUND, "Project not found");
    }
    let human = matches!(principal.kind(), PrincipalKind::Local | PrincipalKind::Session { .. });
    let owner = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM public.projects WHERE org_id=$1 AND id=$2 AND created_by=$3)")
        .bind(scope.org_id()).bind(scope.project_id()).bind(principal.user_id()).fetch_one(&storage.pool).await;
    match owner {
        Ok(true) if human => (),
        Ok(_) => return error(StatusCode::FORBIDDEN, "Only the project owner can record evidence"),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "Owner lookup failed"),
    }
    let Ok(bytes) = to_bytes(request.into_body(), 16384).await else {
        return error(StatusCode::BAD_REQUEST, "Evidence is unreadable or too large");
    };
    let Ok(input) = serde_json::from_slice::<Assessment>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid evidence fields");
    };
    match trace::record(&storage.pool, scope.org_id(), &project, principal.user_id(), &input).await {
        Ok(()) => native_json(StatusCode::CREATED, json!({"recorded": true}), &headers),
        Err(cause @ RecordError::Invalid) => error(StatusCode::BAD_REQUEST, &cause.to_string()),
        Err(cause @ (RecordError::Stale | RecordError::Unverified)) => error(StatusCode::CONFLICT, &cause.to_string()),
        Err(RecordError::Store(cause)) => {
            tracing::warn!(%project, reason = ?cause, "clause evidence not recorded");
            error(StatusCode::INTERNAL_SERVER_ERROR, "Could not record the evidence")
        }
    }
}
