use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::Extension;
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{Local, Utc};
use scarlett_core::daily::cadence::RecordDecision;
use serde_json::json;

use super::{ProjectReads, missing, native_json};
use super::super::contract::{PrincipalKind, authorize_request};

pub(in super::super) async fn record(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let error = |status, message| native_json(status, json!({"error": message}), &headers);
    let Ok(Path(id)) = path else { return missing(&headers) };
    let (principal, scope) = match authorize_request(&storage.pool, &request).await {
        Ok(pair) => pair,
        Err(err) => return error(err.status(), "Project authorization failed"),
    };
    if scope.org_id() != "local" || scope.project_id().to_string() != id.to_ascii_lowercase() {
        return missing(&headers);
    }
    if !matches!(principal.kind(), PrincipalKind::Local | PrincipalKind::Session { .. }) {
        return error(StatusCode::FORBIDDEN, "A human project owner must record the decision");
    }
    let allowed = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM public.projects WHERE org_id=$1 AND id=$2 AND created_by=$3)")
        .bind(scope.org_id()).bind(scope.project_id()).bind(principal.user_id()).fetch_one(&storage.pool).await;
    if !matches!(allowed, Ok(true)) {
        return error(if allowed.is_ok() { StatusCode::FORBIDDEN } else { StatusCode::INTERNAL_SERVER_ERROR }, "Only the project owner can decide");
    }
    let Ok(bytes) = to_bytes(request.into_body(), 4096).await else { return error(StatusCode::BAD_REQUEST, "Decision body is unreadable or too large") };
    let Ok(input) = serde_json::from_slice::<RecordDecision>(&bytes) else { return error(StatusCode::BAD_REQUEST, "Expected cadence, reviewFrom, reviewTo, decisionId and decision") };
    if !input.valid(Utc::now(), &Local) {
        return error(StatusCode::BAD_REQUEST, "The period is not a completed review, or the answer is not one of its choices");
    }
    let result = sqlx::query("INSERT INTO public.factory_review_decisions (org_id,factory_project_id,cadence,review_from,review_to,decision_id,decision,decided_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (org_id,factory_project_id,cadence,review_from,decision_id) DO UPDATE SET decision=EXCLUDED.decision, decided_by=EXCLUDED.decided_by, decided_at=clock_timestamp()")
        .bind(scope.org_id()).bind(id.to_ascii_lowercase()).bind(input.cadence.key()).bind(input.review_from).bind(input.review_to).bind(&input.decision_id).bind(&input.decision).bind(principal.user_id()).execute(&storage.pool).await;
    match result {
        Ok(_) => native_json(StatusCode::OK, json!({"recorded": true, "decision": input.decision}), &headers),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Could not record the review decision"),
    }
}
