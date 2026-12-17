use chrono::Utc;
use serde_json::Map;

use super::super::super::{
    factory_mastra_api_agents::agent_is_registered,
    factory_mastra_api_scores::scorer_is_registered,
    factory_mastra_api_workflows::workflow_is_registered,
};
use super::super::super::factory_request_auth::{RequestAuth, resolve_request_auth};
use super::super::super::factory_stored_judge_runtime::{
    ExperimentScore, StoredJudgeConfig, score_experiment_item,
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
    let judge = request.extensions().get::<StoredJudgeConfig>().cloned();
    let auth = resolve_request_auth(&request).ok();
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
    let target_id = capture.binding.target_id.clone().unwrap_or_default();
    match targeted_results::settle(pool, key, attempt, capture, execution).await {
        Ok(Ok(result)) => {
            let scores = score_settled_item(pool, judge.as_ref(), auth.as_ref(), &key, attempt, &target_id, &result)
                .await;
            native_json(
                StatusCode::OK,
                json!({"result":result,"scores":scores}),
                &headers,
            )
        }
        Ok(Err(rejection)) => rejected(&headers, key, rejection),
        Err(error) => storage_error(&headers, error),
    }
}

async fn score_settled_item(
    pool: &PgPool,
    judge: Option<&StoredJudgeConfig>,
    auth: Option<&RequestAuth>,
    key: &RunKey<'_>,
    attempt: i32,
    target_id: &str,
    result: &Value,
) -> Vec<Value> {
    let Some(config) = judge.filter(|config| config.enabled()) else {
        return Vec::new();
    };
    let Some(auth) = auth else {
        return Vec::new();
    };
    let Some(result_id) = result.get("id").and_then(Value::as_str) else {
        return Vec::new();
    };
    let claim = sqlx::query_as::<_, (Value, Option<String>)>(
        r#"UPDATE mastra_experiment_scorer_jobs
           SET status='running',"updatedAt"=now()
           WHERE "experimentId"=$1 AND "itemId"=$2 AND attempt=$3 AND status='pending'
           RETURNING "scorerIds","resultId""#,
    )
    .bind(key.experiment)
    .bind(key.item)
    .bind(attempt)
    .fetch_optional(pool)
    .await;
    let Ok(Some((scorer_ids_json, result_id_returned))) = claim else {
        return Vec::new();
    };
    if result_id_returned.as_deref() != Some(result_id) {
        return Vec::new();
    }
    let Some(scorer_ids_array) = scorer_ids_json.as_array() else {
        return Vec::new();
    };
    let scorer_ids: Vec<String> = scorer_ids_array
        .iter()
        .filter_map(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect();
    if scorer_ids.is_empty() {
        mark_job_completed(pool, key, attempt).await;
        return Vec::new();
    }
    let output = match result.get("output") {
        Some(value) if !value.is_null() => value,
        _ => {
            mark_job_failed(pool, key, attempt).await;
            return Vec::new();
        }
    };
    let experiment = ExperimentScore {
        org_id: &auth.org_id,
        user_id: &auth.user_id,
        experiment_id: key.experiment,
        item_id: key.item,
        dataset_id: key.dataset,
        attempt,
        target_id,
        input: result.get("input").unwrap_or(&Value::Null),
        output,
    };
    let rows = score_experiment_item(pool, config, &experiment, &scorer_ids).await;
    mark_job_completed(pool, key, attempt).await;
    rows.into_iter()
        .map(|row| json!({"scorerId":row.scorer_id,"score":row.score,"reason":row.reason}))
        .collect()
}

async fn mark_job_completed(pool: &PgPool, key: &RunKey<'_>, attempt: i32) {
    let _ = sqlx::query(
        r#"UPDATE mastra_experiment_scorer_jobs
           SET status='completed',"updatedAt"=now()
           WHERE "experimentId"=$1 AND "itemId"=$2 AND attempt=$3 AND status='running'"#,
    )
    .bind(key.experiment)
    .bind(key.item)
    .bind(attempt)
    .execute(pool)
    .await;
}

async fn mark_job_failed(pool: &PgPool, key: &RunKey<'_>, attempt: i32) {
    let _ = sqlx::query(
        r#"UPDATE mastra_experiment_scorer_jobs
           SET status='failed',"updatedAt"=now()
           WHERE "experimentId"=$1 AND "itemId"=$2 AND attempt=$3 AND status='running'"#,
    )
    .bind(key.experiment)
    .bind(key.item)
    .bind(attempt)
    .execute(pool)
    .await;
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
