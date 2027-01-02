use chrono::Utc;
use serde_json::Map;

use super::super::super::{
    request_auth::RequestAuth, agents::agent_is_registered,
    scores::scorer_is_registered,
    workflows::workflow_is_registered,
};
use super::super::targeted_scoring::ScoringRuntime;
use super::output_processor;
use super::targeted_results::{self, Capture, Execution, Rejected, RunKey, Settled};
use super::*;

const UNSUPPORTED_SCORING: &str = "Native targeted experiment scoring is not supported";

pub(in super::super) async fn run_experiment_item(
    project: &ProjectReads,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
    item_id: &str,
    scope: &StoredScope,
) -> Response {
    let pool = &project.pool;
    let headers = request.headers().clone();
    let selections = request.extensions().get::<std::sync::Arc<super::super::super::stored_agents::models::Selections>>().cloned();
    let project_scope = request.extensions().get::<super::super::contract::ProjectScope>().cloned();
    let scoring = request.extensions().get::<ScoringRuntime>().cloned();
    let controller = request.extensions().get::<std::sync::Arc<crate::units::agent_controller::ControllerTurnRuntime>>().cloned();
    let auth = scoring.as_ref().map(|_| RequestAuth {
            user_id: scope.user_id().to_string(),
            org_id: scope.org_id().to_string(),
            project_id: Some(scope.project_id()),
        });
    let Some(RunOptions {
        attempt,
        mut context,
        agent_model,
        item_timeout,
    }) = RunOptions::parse(request).await
    else {
        return failure(&headers, StatusCode::BAD_REQUEST, "Invalid request body");
    };
    let key = RunKey {
        dataset: dataset_id,
        experiment: experiment_id,
        item: item_id,
    };
    let capture = match targeted_results::capture_manual(pool, key, scope).await {
        Ok(Ok(capture)) => capture,
        Ok(Err(rejection)) => return rejected(&headers, key, rejection),
        Err(error) => return storage_error(&headers, error),
    };
    let auth = auth.filter(|_| scoring.as_ref().is_some_and(ScoringRuntime::enabled)
        || capture.scorer_ids().is_some_and(crate::units::stored_judge_runtime::builtin::local_only));
    if let Err((status, message)) = admit(&capture, agent_model.is_some(), auth.as_ref()) {
        return failure(&headers, status, message);
    }
    let agent = if capture.binding.target_type.as_deref() == Some("agent") && capture.purge_metadata.is_none() {
        let Some(id) = capture.binding.target_id.as_deref() else {
            return failure(&headers, StatusCode::INTERNAL_SERVER_ERROR, "Targeted experiment binding is incomplete");
        };
        let options = json!({"agentModel": agent_model});
        match super::super::managed::AgentRun::admit(pool, selections.as_deref(), Some(scope), id, &options, &headers, project_scope.as_ref()).await {
            Ok(agent) => Some(agent),
            Err(response) => return response,
        }
    } else {
        None
    };
    let started_at = Utc::now();
    if let Some(Value::Object(item)) = &capture.revision.context {
        context.extend(item.iter().map(|(key, value)| (key.clone(), value.clone())));
    }
    let (outcome, retries) = if capture.purge_metadata.is_some() {
        (None, 0)
    } else if let Some(agent) = agent {
        let (outcome, retries) = agent.execute(project, &capture.revision.input, Some(&Value::Object(context)), project_scope.as_ref()).await;
        (Some(outcome), retries)
    } else if capture.binding.target_type.as_deref() == Some("agent-controller") {
        let options = json!({"agentModel":agent_model,"itemTimeout":item_timeout});
        let run = match super::super::managed::controller_trial::admit(scope, &options, &headers) {
            Ok(run) => run,
            Err(response) => return response,
        };
        let (outcome, retries) = super::super::managed::controller_trial::execute(
            controller.as_deref(), project, &run, &capture.revision.input, Some(&Value::Object(context)),
        ).await;
        (Some(outcome), retries)
    } else if capture.binding.target_type.as_deref() == Some("scorer") {
        let config = scoring.as_ref().map(ScoringRuntime::config);
        let default = crate::units::stored_judge_runtime::StoredJudgeConfig::default();
        let outcome = crate::units::stored_judge_runtime::run_scorer_target(
            pool, config.unwrap_or(&default), scope.org_id(), scope.project_key(),
            (experiment_id, dataset_id, item_id, attempt),
            capture.binding.target_id.as_deref().unwrap_or_default(), &capture.revision.input,
        ).await.map_err(output_processor::ProcessorError::Agent);
        (Some(outcome), 0)
    } else if let Some(id) = capture.binding.target_id.as_deref().filter(|id| *id != output_processor::TARGET_ID) {
        (Some(super::super::managed::execute_input_workflow(id, &capture.revision.input)), 0)
    } else {
        (Some(output_processor::execute(&capture.revision.input, &context)), 0)
    };
    let execution = Execution {
        started_at,
        completed_at: Utc::now(),
        outcome,
        retries,
    };
    #[cfg(test)]
    if let Ok(hook) = BEFORE_SETTLEMENT.try_with(Clone::clone) {
        hook.captured.notify_one();
        hook.resume.notified().await;
    }
    match targeted_results::settle(pool, key, attempt, capture, execution, scope, auth.as_ref())
        .await
    {
        Ok(Ok(settled)) => respond(pool, &headers, scoring.as_ref(), settled).await,
        Ok(Err(rejection)) => rejected(&headers, key, rejection),
        Err(error) => storage_error(&headers, error),
    }
}

async fn respond(
    pool: &PgPool,
    headers: &HeaderMap,
    scoring: Option<&ScoringRuntime>,
    settled: Settled,
) -> Response {
    let scores = match (&settled.job_id, scoring) {
        (Some(job), Some(scoring)) => match scoring.wait(pool, job).await {
            Ok(Some(scores)) => scores,
            Ok(None) => {
                return failure(
                    headers,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Experiment scores are unavailable",
                );
            }
            Err(error) => return storage_error(headers, error),
        },
        (Some(_), None) => {
            return failure(
                headers,
                StatusCode::SERVICE_UNAVAILABLE,
                "Experiment scoring runtime unavailable",
            );
        }
        (None, _) => json!([]),
    };
    native_json(
        StatusCode::OK,
        json!({"result":settled.result,"scores":scores}),
        headers,
    )
}

#[cfg(test)]
#[derive(Default)]
pub(in super::super) struct BeforeSettlement {
    pub captured: tokio::sync::Notify,
    pub resume: tokio::sync::Notify,
}

#[cfg(test)]
tokio::task_local! {
    pub(in super::super) static BEFORE_SETTLEMENT: std::sync::Arc<BeforeSettlement>;
}

#[derive(Default)]
struct RunOptions {
    attempt: i32,
    context: Map<String, Value>,
    agent_model: Option<Value>,
    item_timeout: Option<Value>,
}

impl RunOptions {
    async fn parse(request: Request) -> Option<Self> {
        let bytes = axum::body::to_bytes(request.into_body(), BODY_LIMIT)
            .await
            .ok()?;
        if bytes.is_empty() {
            return Some(Self::default());
        }
        let mut fields: Map<String, Value> = serde_json::from_slice(&bytes).ok()?;
        let context = match fields.remove("requestContext") {
            Some(Value::Object(context)) => context,
            Some(_) => return None,
            None => Map::new(),
        };
        let attempt = match fields.get("attempt") {
            Some(value) => parse_attempt(value)?,
            None => 0,
        };
        let agent_model = match fields.get("agentModel") {
            None => None,
            Some(model) => {
                let named = |field: &str| {
                    model
                        .get(field)
                        .and_then(Value::as_str)
                        .is_some_and(|name| !name.is_empty())
                };
                if !named("provider") || !named("modelId") {
                    return None;
                }
                Some(model.clone())
            }
        };
        Some(Self {
            attempt,
            context,
            agent_model,
            item_timeout: fields.remove("itemTimeout"),
        })
    }
}

fn parse_attempt(value: &Value) -> Option<i32> {
    let number = value.as_f64()?;
    if (0.0..=f64::from(i32::MAX)).contains(&number) && number.fract() == 0.0 {
        Some(number as i32)
    } else {
        None
    }
}

fn admit(
    capture: &Capture,
    agent_model: bool,
    auth: Option<&RequestAuth>,
) -> Result<(), (StatusCode, String)> {
    let (Some(target_type), Some(target_id)) = (
        capture.binding.target_type.as_deref(),
        capture.binding.target_id.as_deref(),
    ) else {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Targeted experiment binding is incomplete".to_owned(),
        ));
    };
    if agent_model && !matches!(target_type, "agent" | "agent-controller") {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "agentModel is only supported for agent and agent-controller targets".to_owned(),
        ));
    }
    let registered = match target_type {
        "workflow" => workflow_is_registered(target_id),
        "agent" => agent_is_registered(target_id),
        "agent-controller" => super::experiments::input::agent_controller_is_registered(target_id),
        "scorer" => scorer_is_registered(target_id),
        _ => false,
    };
    if !registered {
        return Err((
            StatusCode::NOT_FOUND,
            format!("Target not found: {target_type} \"{target_id}\""),
        ));
    }
    if capture.purge_metadata.is_some() {
        return Ok(());
    }
    if auth.is_none() && capture.scorer_ids().is_some() {
        return Err((StatusCode::NOT_IMPLEMENTED, UNSUPPORTED_SCORING.to_owned()));
    }
    Ok(())
}

fn rejected(headers: &HeaderMap, key: RunKey<'_>, rejection: Rejected) -> Response {
    let RunKey {
        dataset,
        experiment,
        item,
    } = key;
    let (status, message) = match rejection {
        Rejected::DatasetMissing => (StatusCode::NOT_FOUND, "Dataset not found".to_owned()),
        Rejected::ExperimentMissing => (
            StatusCode::NOT_FOUND,
            format!("Experiment not found: {experiment}"),
        ),
        Rejected::Targetless => (
            StatusCode::BAD_REQUEST,
            format!(
                "Experiment {experiment} has no target; ingest results via submitExperimentResult instead"
            ),
        ),
        Rejected::Terminal(status) => (
            StatusCode::CONFLICT,
            format!("Experiment {experiment} is already {status}; no further items can be run"),
        ),
        Rejected::ItemMissing(pin) => {
            let version = pin.map_or_else(|| "undefined".to_owned(), |version| version.to_string());
            (
                StatusCode::NOT_FOUND,
                format!("Item {item} not found in dataset {dataset} at version {version}"),
            )
        }
        Rejected::Changed => (
            StatusCode::CONFLICT,
            "Experiment or pinned dataset item changed during execution".to_owned(),
        ),
        Rejected::Managed => (
            StatusCode::CONFLICT,
            "Managed experiment item runs are owned by the durable worker".to_owned(),
        ),
        Rejected::UnsupportedScoring => {
            (StatusCode::NOT_IMPLEMENTED, UNSUPPORTED_SCORING.to_owned())
        }
    };
    failure(headers, status, message)
}

fn storage_error(headers: &HeaderMap, error: sqlx::Error) -> Response {
    tracing::error!(%error, "Could not persist targeted experiment item run");
    failure(
        headers,
        StatusCode::INTERNAL_SERVER_ERROR,
        "Error running experiment item",
    )
}

fn failure(headers: &HeaderMap, status: StatusCode, message: impl AsRef<str>) -> Response {
    native_json(status, json!({"error":message.as_ref()}), headers)
}
