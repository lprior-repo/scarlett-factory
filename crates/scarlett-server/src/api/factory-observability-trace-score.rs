use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    factory_request_auth::RequestAuth,
    factory_stored_judge_runtime::{
        self, StoredJudgeConfig, TraceScoreTarget, TraceScorerError,
    },
    parity::mastra::stored_scope::StoredScope,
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
    org_id: &str,
    scorer_name: &str,
) -> Result<factory_stored_judge_runtime::TraceScorer, (StatusCode, Value)> {
    let error =
        match factory_stored_judge_runtime::resolve_trace_scorer(pool, config, org_id, scorer_name)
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
    auth: Option<&RequestAuth>,
    config: &StoredJudgeConfig,
) -> Result<(StatusCode, Value), String> {
    let Some(auth) = auth else {
        return Ok((StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"})));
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
    let scorer = match resolve_scorer(pool, config, &auth.org_id, &parsed.scorer_name).await {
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
    let auth = auth.clone();
    crate::units::background_tasks::spawn(async move {
        factory_stored_judge_runtime::execute_trace_scoring(
            pool, scorer, auth, project_id, targets, permit, owner_id,
        )
        .await;
    });
    Ok((StatusCode::OK, response))
}

pub(crate) async fn recover_interrupted(pool: &PgPool) -> Result<u64, sqlx::Error> {
    trace_score_jobs::recover_expired(pool).await
}
