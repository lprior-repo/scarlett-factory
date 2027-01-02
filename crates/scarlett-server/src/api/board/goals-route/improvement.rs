use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use scarlett_core::daily::reviews::RecordImprovementDecision;
use scarlett_runtime::goals::record_improvement_decision;
use scarlett_runtime::goals::factory_experiment::{self, ExperimentError, FactoryExperiment};
use serde_json::json;

use super::{ProjectReads, goals_file, missing, native_json};
use super::super::contract::{PrincipalKind, authorize_request};

#[path = "model-qualification.rs"]
mod model_qualification;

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
    match allowed {
        Ok(true) => (),
        Ok(false) => return error(StatusCode::FORBIDDEN, "Only the project owner can decide"),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "Owner lookup failed"),
    }
    let controller = request.extensions().get::<std::sync::Arc<crate::units::agent_controller::ControllerTurnRuntime>>().cloned();
    let Ok(bytes) = to_bytes(request.into_body(), 32768).await else {
        return error(StatusCode::BAD_REQUEST, "Decision body is unreadable or too large");
    };
    use scarlett_runtime::goals::laboratory::{self, LabError};
    if let Ok(action) = serde_json::from_slice::<laboratory::Action>(&bytes) {
        let file = goals_file();
        return match laboratory::apply(&storage.pool, file.as_deref(), scope.org_id(), scope.project_id(), principal.user_id(), action).await {
            Ok(value) => native_json(StatusCode::OK, value, &headers),
            Err(LabError::Invalid(message)) => error(StatusCode::BAD_REQUEST, message),
            Err(LabError::Conflict(message)) => error(StatusCode::CONFLICT, message),
            Err(LabError::Missing) => missing(&headers),
            Err(LabError::Store(_)) => error(StatusCode::INTERNAL_SERVER_ERROR, "Could not save or read experiment evidence"),
        };
    }
    if bytes.len() > 2048 { return error(StatusCode::BAD_REQUEST, "Invalid experiment protocol or oversized decision"); }
    if let Ok(qualification) = serde_json::from_slice::<model_qualification::Qualification>(&bytes) {
        return model_qualification::qualify(&storage, &scope, principal.user_id(), controller, &headers, qualification).await;
    }
    if let Ok(action) = serde_json::from_slice::<FactoryExperiment>(&bytes) {
        return match factory_experiment::apply(&storage.pool, scope.org_id(), &id.to_ascii_lowercase(), principal.user_id(), action).await {
            Ok(record) => native_json(StatusCode::OK, json!(record), &headers),
            Err(ExperimentError::Invalid) => error(StatusCode::BAD_REQUEST, "Invalid capacity trial"),
            Err(ExperimentError::Active | ExperimentError::Changed) => error(StatusCode::CONFLICT, "Conflicting factory capacity trial"),
            Err(err @ (ExperimentError::InsufficientEvidence | ExperimentError::WithinLimits | ExperimentError::SignalUsed | ExperimentError::Oscillating)) =>
                error(StatusCode::CONFLICT, &err.to_string()),
            Err(ExperimentError::NotActive) => error(StatusCode::NOT_FOUND, "Active factory experiment not found"),
            Err(ExperimentError::Store(_)) => error(StatusCode::INTERNAL_SERVER_ERROR, "Could not update the experiment"),
        };
    }
    let Some(file) = goals_file() else { return missing(&headers) };
    let Ok(input) = serde_json::from_slice::<RecordImprovementDecision>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Expected an improvement decision or a factory experiment action");
    };
    match record_improvement_decision(&storage.pool, &file, scope.org_id(), &scope.project_id().to_string(), principal.user_id(), &input).await {
        Ok(true) => native_json(StatusCode::OK, json!({"decision": input.decision}), &headers),
        Ok(false) => error(StatusCode::NOT_FOUND, "Improvement objective not found"),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Could not record the decision"),
    }
}
