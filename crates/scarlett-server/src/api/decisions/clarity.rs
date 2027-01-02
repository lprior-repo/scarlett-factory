use super::{ProjectReads, contract::{authorize_request, PrincipalKind}, native_json};
use axum::{Extension, body::to_bytes, extract::{Path, Request, Query}, http::{Method, StatusCode, header}, response::Response};
use scarlett_core::clarity::{Command, Invalid};
use scarlett_runtime::pg::clarity::{Error, Owner};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
pub(super) struct Selection { interview: Option<String> }

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>, Path(project): Path<String>,
    Query(selection): Query<Selection>, request: Request,
) -> Response {
    let headers = request.headers().clone();
    let error = |status, message: &str| native_json(status, json!({"error":message}), &headers);
    let (principal, scope) = match authorize_request(&storage.pool, &request).await {
        Ok(pair) => pair,
        Err(e) => return error(e.status(), "Project authorization failed."),
    };
    if scope.project_id().to_string() != project { return error(StatusCode::NOT_FOUND, "Project not found."); }
    let projects = match principal.kind() {
        PrincipalKind::Local => None,
        PrincipalKind::Session { .. } => Some(principal.projects()),
        _ => return error(StatusCode::FORBIDDEN, "Only a human owner can open interviews."),
    };
    let owner = Owner { org:scope.org_id(), project:&project, user:principal.user_id(), projects };
    let command = if request.method() == Method::POST {
        let Ok(bytes) = to_bytes(request.into_body(), 256 * 1024).await else {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "Interview is too large.");
        };
        let Ok(command) = serde_json::from_slice::<Command>(&bytes) else {
            return error(StatusCode::BAD_REQUEST, "Invalid interview command.");
        };
        Some(command)
    } else { None };
    match run(&storage.pool, owner, command, selection.interview.as_deref()).await {
        Ok(conversation) => {
            let mut response = native_json(StatusCode::OK, json!(conversation), &headers);
            response.headers_mut().insert(header::CACHE_CONTROL, header::HeaderValue::from_static("private, no-store"));
            response
        }
        Err(Error::Invalid(Invalid(message))) => error(StatusCode::BAD_REQUEST, message),
        Err(Error::Missing) => error(StatusCode::NOT_FOUND, "Project or work not found."),
        Err(e @ (Error::Stale | Error::Board)) => error(StatusCode::CONFLICT, &e.to_string()),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Interview unavailable. Reload before retrying."),
    }
}

async fn run(pool: &sqlx::PgPool, owner: Owner<'_>, command: Option<Command>, selected: Option<&str>)
    -> Result<scarlett_core::clarity::Conversation, Error> {
    if matches!(command, Some(Command::Approve { .. })) {
        let allowed: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects WHERE org_id=$1 AND id::text=$2 AND created_by=$3)")
            .bind(owner.org).bind(owner.project).bind(owner.user).fetch_one(pool).await?;
        if !allowed { return Err(Error::Missing); }
        super::intake_registry::registry_snapshot(pool, owner.org, owner.project).await.map_err(|_| Error::Board)?;
    }
    let mut tx = pool.begin().await?;
    let allowed: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects WHERE org_id=$1 AND id::text=$2 AND created_by=$3 FOR SHARE)")
        .bind(owner.org).bind(owner.project).bind(owner.user).fetch_one(&mut *tx).await?;
    if !allowed { return Err(Error::Missing); }
    if let Some(command) = command && owner.apply(&mut tx, command).await? {
        super::feed_events::bump_board_version(&mut *tx, owner.org, owner.project).await?;
    }
    let view = owner.view(&mut tx, selected).await?;
    tx.commit().await?;
    Ok(view)
}
