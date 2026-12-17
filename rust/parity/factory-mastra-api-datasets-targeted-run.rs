use chrono::Utc;
use serde_json::Map;

use super::super::super::{
    factory_mastra_api_agents::agent_is_registered,
    factory_mastra_api_scores::scorer_is_registered,
    factory_mastra_api_workflows::workflow_is_registered,
};
use super::output_processor;
use super::targeted_results::{self, Capture, Execution, Rejected, RunKey};
use super::*;

pub(in super::super) async fn run_experiment_item(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
    item_id: &str,
) -> Response {
    let headers = request.headers().clone();
    let Some(RunOptions { attempt, mut context }) = RunOptions::parse(request).await else {
        return failure(&headers, StatusCode::BAD_REQUEST, "Invalid request body");
    };
    let key = RunKey {
        dataset: dataset_id,
        experiment: experiment_id,
        item: item_id,
    };
    let capture = match targeted_results::capture(pool, key).await {
        Ok(Ok(capture)) => capture,
        Ok(Err(rejection)) => return rejected(&headers, key, rejection),
        Err(error) => return storage_error(&headers, error),
    };
    if let Err((status, message)) = admit(&capture) {
        return failure(&headers, status, message);
    }
    let started_at = Utc::now();
    let outcome = capture.purge_metadata.is_none().then(|| {
        if let Some(Value::Object(item)) = &capture.revision.context {
            context.extend(item.iter().map(|(key, value)| (key.clone(), value.clone())));
        }
        output_processor::execute(&capture.revision.input, &context)
    });
    let execution = Execution {
        started_at,
        completed_at: Utc::now(),
        outcome,
    };
    #[cfg(test)]
    if let Ok(hook) = BEFORE_SETTLEMENT.try_with(Clone::clone) {
        hook.captured.notify_one();
        hook.resume.notified().await;
    }
    match targeted_results::settle(pool, key, attempt, capture, execution).await {
        Ok(Ok(result)) => native_json(
            StatusCode::OK,
            json!({"result":result,"scores":[]}),
            &headers,
        ),
        Ok(Err(rejection)) => rejected(&headers, key, rejection),
        Err(error) => storage_error(&headers, error),
    }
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
}

impl RunOptions {
    async fn parse(request: Request) -> Option<Self> {
        let bytes = axum::body::to_bytes(request.into_body(), BODY_LIMIT).await.ok()?;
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
        Some(Self { attempt, context })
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

fn admit(capture: &Capture) -> Result<(), (StatusCode, String)> {
    let (Some(target_type), Some(target_id)) = (
        capture.binding.target_type.as_deref(),
        capture.binding.target_id.as_deref(),
    ) else {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Targeted experiment binding is incomplete".to_owned(),
        ));
    };
    let registered = match target_type {
        "workflow" => workflow_is_registered(target_id),
        "agent" => agent_is_registered(target_id),
        "scorer" => scorer_is_registered(target_id),
        _ => false,
    };
    if !registered {
        return Err((
            StatusCode::NOT_FOUND,
            format!("Target not found: {target_type} \"{target_id}\""),
        ));
    }
    if (target_type, target_id) != ("workflow", output_processor::TARGET_ID) {
        return Err((
            StatusCode::NOT_IMPLEMENTED,
            "native_route_unavailable".to_owned(),
        ));
    }
    if capture.purge_metadata.is_some() {
        return Ok(());
    }
    if !output_processor::supports_input(&capture.revision.input) {
        return Err((
            StatusCode::NOT_IMPLEMENTED,
            "Native output processor requires outputStep with empty messages and systemMessages".to_owned(),
        ));
    }
    let scorer_ids = [
        capture.binding.scorer_ids.as_ref(),
        capture.revision.scorer_ids.as_ref(),
        capture.dataset_scorer_ids.as_ref(),
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_null());
    if scorer_ids.is_some_and(|ids| !ids.as_array().is_some_and(Vec::is_empty)) {
        return Err((
            StatusCode::NOT_IMPLEMENTED,
            "Native targeted experiment scoring is not supported".to_owned(),
        ));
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
        Rejected::ExperimentMissing => (StatusCode::NOT_FOUND, format!("Experiment not found: {experiment}")),
        Rejected::Targetless => (StatusCode::BAD_REQUEST, format!("Experiment {experiment} has no target; ingest results via submitExperimentResult instead")),
        Rejected::Terminal(status) => (StatusCode::CONFLICT, format!("Experiment {experiment} is already {status}; no further items can be run")),
        Rejected::ItemMissing(pin) => {
            let version = pin.map_or_else(|| "undefined".to_owned(), |version| version.to_string());
            (StatusCode::NOT_FOUND, format!("Item {item} not found in dataset {dataset} at version {version}"))
        }
        Rejected::Changed => (StatusCode::CONFLICT, "Experiment or pinned dataset item changed during execution".to_owned()),
    };
    failure(headers, status, message)
}

fn storage_error(headers: &HeaderMap, error: sqlx::Error) -> Response {
    tracing::error!(%error, "Could not persist targeted experiment item run");
    failure(headers, StatusCode::INTERNAL_SERVER_ERROR, "Error running experiment item")
}

fn failure(headers: &HeaderMap, status: StatusCode, message: impl AsRef<str>) -> Response {
    native_json(status, json!({"error":message.as_ref()}), headers)
}
