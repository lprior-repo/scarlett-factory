use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    factory_request_auth::RequestAuth,
    factory_scarlett_eval_scope::EvalScope,
    factory_stored_judge_runtime::{self, StoredJudgeConfig, TraceScoreTarget, TraceScorerError},
};

pub(super) const BODY_LIMIT: usize = 262_144;
pub(super) const MAX_TARGETS: usize = 100;

#[cfg(test)]
#[path = "factory-observability-trace-score/tests.rs"]
mod tests;
#[path = "factory-observability-trace-score/validation.rs"]
mod validation;

async fn resolve_scorer(
    pool: &PgPool,
    config: &StoredJudgeConfig,
    scope: &EvalScope,
    scorer_name: &str,
) -> Result<factory_stored_judge_runtime::TraceScorer, (StatusCode, Value)> {
    let error = match factory_stored_judge_runtime::resolve_trace_scorer(
        pool,
        config,
        scope,
        scorer_name,
    )
            .await
        {
            Ok(scorer) => return Ok(scorer),
            Err(error) => error,
        };
    let status = match error {
        TraceScorerError::NotFound => StatusCode::NOT_FOUND,
        TraceScorerError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        TraceScorerError::Unsupported => StatusCode::NOT_IMPLEMENTED,
        TraceScorerError::Storage => {
            tracing::warn!("Trace scorer definition lookup failed");
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    let message = match error {
        TraceScorerError::NotFound => format!("Scorer '{scorer_name}' not found"),
        TraceScorerError::Unavailable => "Trace scorer runtime is unavailable".to_owned(),
        TraceScorerError::Unsupported => {
            "Scorer is not supported by the native trace scoring runtime".to_owned()
        }
        TraceScorerError::Storage => "Scorer lookup failed".to_owned(),
    };
    Err((status, json!({"error":message})))
}

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    local: bool,
    scope: &EvalScope,
    config: &StoredJudgeConfig,
) -> Result<(StatusCode, Value), String> {
    let auth = RequestAuth {
        user_id: scope.user_id.clone(),
        org_id: scope.org_id.clone(),
    };
    if !local {
        return Ok((StatusCode::NOT_IMPLEMENTED, validation::unavailable()));
    }
    let parsed = match validation::parse(body) {
        Ok(parsed) => parsed,
        Err(message) => {
            let status = if message == "Request body too large" {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_REQUEST
            };
            return Ok((
                status,
                json!({"error":"Invalid request body","issues":[{"field":"body","message":message}]}),
            ));
        }
    };
    let permit = match factory_stored_judge_runtime::try_trace_scoring_admission() {
        Ok(permit) => permit,
        Err(()) => {
            return Ok((
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"Trace scoring capacity is full"}),
            ));
        }
    };
    let scorer = match resolve_scorer(pool, config, scope, &parsed.scorer_name).await {
        Ok(scorer) => scorer,
        Err(response) => return Ok(response),
    };
    let count = parsed.targets.len();
    let targets = parsed
        .targets
        .into_iter()
        .map(|target| TraceScoreTarget {
            trace_id: target.trace_id,
            span_id: target.span_id,
        })
        .collect();
    let response = json!({
        "status":"success",
        "message":format!("Scoring started for {count} {}", if count == 1 { "trace" } else { "traces" }),
        "traceCount":count,
    });
    let pool = pool.clone();
    let project_id = scope.project_id.clone();
    tokio::spawn(async move {
        factory_stored_judge_runtime::execute_trace_scoring(
            pool,
            scorer,
            auth,
            project_id,
            targets,
            permit,
        )
        .await;
    });
    Ok((StatusCode::OK, response))
}
